use std::sync::Arc;

use serde::Serialize;
use tokio::sync::RwLock;
use whatsapp_agent_core::{
    Attachment, ControlService, MessageRole, NewRoomMessage, QuotedMessage, ReactionEvent,
    RoomMemoryStore, RoomSession, SessionMode, TopicSelection,
};

use crate::context::ContextBuilder;
use crate::error::AgentError;
use crate::llm::{LlmMessage, LlmProvider, LlmRequest};
use crate::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry, now_epoch_ms};

const DEFAULT_HISTORY_LIMIT: usize = 35;
const DEFAULT_MAX_STEPS: usize = 5;
const DEFAULT_MAX_CHUNK_CHARS: usize = 700;

/// Inbound event from any messaging channel (or CLI/API simulator).
#[derive(Debug, Clone, Default)]
pub struct InboundEvent {
    pub room_id: String,
    pub sender_name: String,
    pub sender_id: Option<String>,
    pub sender_is_admin: bool,
    pub content: String,
    pub external_message_id: Option<String>,
    pub reply_to: Option<QuotedMessage>,
    pub reaction: Option<ReactionEvent>,
    pub is_bot_mentioned: bool,
    pub attachments: Vec<Attachment>,
    pub has_link: bool,
    /// Original transport timestamp (epoch ms), when known.
    pub timestamp_epoch_ms: Option<i64>,
}

/// Outcome of running the tutor agent on an inbound event or burst.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum AgentDecision {
    Silent,
    Reply {
        chunks: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_to_message_id: Option<String>,
    },
    React {
        target_message_id: String,
        emoji: String,
    },
}

/// Result of analyzing historical messages to improve tutor persona/behavior.
#[derive(Debug, Clone, Serialize)]
pub struct LearnedPersonaReport {
    pub scope: String,
    pub messages_analyzed: usize,
    pub summary: String,
    pub suggested_persona_instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_room_instructions: Option<String>,
    pub applied: bool,
}

/// Bounded ReAct/tool-calling tutor runner scoped per registered `Room`.
pub struct AgentRunner {
    control: Arc<ControlService>,
    memory: Arc<dyn RoomMemoryStore>,
    llm: Arc<dyn LlmProvider>,
    tools: RwLock<ToolRegistry>,
    max_steps: usize,
    history_limit: usize,
}

impl AgentRunner {
    pub fn new(
        control: Arc<ControlService>,
        memory: Arc<dyn RoomMemoryStore>,
        llm: Arc<dyn LlmProvider>,
    ) -> Self {
        Self {
            control,
            memory,
            llm,
            tools: RwLock::new(ToolRegistry::with_default_tutor_tools()),
            max_steps: DEFAULT_MAX_STEPS,
            history_limit: DEFAULT_HISTORY_LIMIT,
        }
    }

    /// Replaces external (e.g. MCP) tools while preserving built-in tutor tools.
    pub async fn set_extra_tools(&self, extra: Vec<Arc<dyn Tool>>) {
        let mut registry = ToolRegistry::with_default_tutor_tools();
        for tool in extra {
            registry.register(tool);
        }
        *self.tools.write().await = registry;
    }

    /// Tests connectivity and latency for a configured provider & optional model name.
    pub async fn test_provider(
        &self,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> Result<crate::llm::ProviderTestResult, AgentError> {
        self.llm.test_provider(provider_id, model_name).await
    }

    /// Returns recent persisted messages for a room (for dashboard live monitor).
    pub async fn recent_messages(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<Vec<whatsapp_agent_core::RoomMessage>, AgentError> {
        Ok(self.memory.recent_room_messages(room_id, limit).await?)
    }

    /// Returns paginated room messages, optionally before a message id.
    pub async fn room_messages_page(
        &self,
        room_id: &str,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<whatsapp_agent_core::RoomMessage>, AgentError> {
        Ok(self
            .memory
            .room_messages_page(room_id, before_id, limit)
            .await?)
    }

    /// Persists a historical/imported inbound event without triggering a tutor turn.
    pub async fn persist_history_event(&self, event: InboundEvent) -> Result<(), AgentError> {
        let (stored_content, reply_to_id, reply_to_excerpt) = format_inbound_for_memory(&event);
        if stored_content.trim().is_empty() {
            return Ok(());
        }
        self.memory
            .append_room_message(NewRoomMessage {
                room_id: event.room_id,
                external_message_id: event.external_message_id,
                reply_to_message_id: reply_to_id,
                reply_to_excerpt,
                sender_name: event.sender_name,
                sender_id: event.sender_id,
                role: MessageRole::Student,
                content: stored_content,
                created_at_epoch_ms: event.timestamp_epoch_ms.unwrap_or_else(now_epoch_ms),
            })
            .await?;
        Ok(())
    }

    /// Analyzes historical messages and suggests/applies persona improvements.
    pub async fn learn_from_history(
        &self,
        room_id: Option<&str>,
        limit: usize,
        apply: bool,
    ) -> Result<LearnedPersonaReport, AgentError> {
        let limit = limit.clamp(10, 500);
        let mut scope = "global".to_string();
        let mut rooms = self.control.list_rooms().await?;
        if let Some(room_id) = room_id {
            rooms.retain(|r| r.id == room_id);
            scope = room_id.to_string();
            if rooms.is_empty() {
                return Err(AgentError::RoomNotFound(room_id.to_string()));
            }
        }

        let mut transcript = String::new();
        let mut messages_analyzed = 0usize;
        for room in &rooms {
            let msgs = self
                .memory
                .recent_room_messages(&room.id, limit)
                .await?;
            if msgs.is_empty() {
                continue;
            }
            transcript.push_str(&format!(
                "\n## Room: {} ({}, {})\n",
                room.name,
                room.kind.as_str(),
                room.subject_track.as_deref().unwrap_or("general")
            ));
            for msg in &msgs {
                let role = match msg.role {
                    MessageRole::Student => "student",
                    MessageRole::Assistant => "assistant",
                    MessageRole::System => "system",
                };
                let sender = msg.sender_name.replace('\n', " ");
                let mut content = msg.content.replace('\n', " ").trim().to_string();
                if content.chars().count() > 300 {
                    content = content.chars().take(300).collect::<String>();
                    content.push_str("...");
                }
                transcript.push_str(&format!("- [{role}] {sender}: {content}\n"));
                messages_analyzed += 1;
            }
        }

        if messages_analyzed == 0 {
            return Ok(LearnedPersonaReport {
                scope,
                messages_analyzed: 0,
                summary: "No messages found to analyze.".to_string(),
                suggested_persona_instructions: String::new(),
                suggested_room_instructions: None,
                applied: false,
            });
        }

        let current_cfg = self.control.get_agent_config().await?;
        let room_custom = if rooms.len() == 1 {
            rooms[0].custom_instructions.clone().unwrap_or_default()
        } else {
            String::new()
        };

        let prompt = format!(
            "You are improving a WhatsApp JAMB tutor agent based on observed chat history.\n\
             Analyze the transcript and produce concrete, actionable improvements.\n\
             Focus on: WhatsApp brevity, human Nigerian tutor tone, avoiding AI filler, not repeating explanations, \
             handling confusion markers (??/huh) correctly, not leaking internal tool/control text, \
             avoiding essay dumps, using clean WhatsApp formatting, asking at most one real drill question, \
             and staying on-topic.\n\n\
             Current global persona_instructions:\n{}\n\n\
             Current room custom_instructions:\n{}\n\n\
             Return ONLY valid JSON with this shape:\n\
             {{\n\
               \"summary\": \"short paragraph\",\n\
               \"suggested_persona_instructions\": \"concise global persona instructions to append/set\",\n\
               \"suggested_room_instructions\": \"concise room instructions or empty string\"\n\
             }}\n\n\
             Transcript:\n{}",
            if current_cfg.persona_instructions.trim().is_empty() {
                "(empty)".to_string()
            } else {
                current_cfg.persona_instructions.clone()
            },
            if room_custom.trim().is_empty() {
                "(empty)".to_string()
            } else {
                room_custom
            },
            transcript
        );

        let response = self
            .llm
            .complete(LlmRequest {
                messages: vec![LlmMessage::user(prompt)],
                tools: vec![],
                preferred_model_id: None,
            })
            .await?;

        let raw = response.text.unwrap_or_default();
        let parsed: serde_json::Value = serde_json::from_str(raw.trim())
            .or_else(|_| {
                let start = raw.find('{');
                let end = raw.rfind('}');
                match (start, end) {
                    (Some(s), Some(e)) if e > s => serde_json::from_str(&raw[s..=e]),
                    _ => Err(serde_json::Error::io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "no json",
                    ))),
                }
            })
            .unwrap_or_else(|_| serde_json::json!({"summary": raw.trim()}));

        let summary = parsed
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("History analyzed.")
            .trim()
            .to_string();
        let suggested_persona_instructions = parsed
            .get("suggested_persona_instructions")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let suggested_room_instructions = parsed
            .get("suggested_room_instructions")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut applied = false;
        if apply {
            if !suggested_persona_instructions.is_empty() {
                let mut cfg = current_cfg;
                cfg.persona_instructions = suggested_persona_instructions.clone();
                self.control.set_agent_config(cfg).await?;
                applied = true;
            }
            if rooms.len() == 1
                && let Some(room_instr) = suggested_room_instructions.as_ref()
            {
                let mut room = rooms[0].clone();
                room.custom_instructions = Some(room_instr.clone());
                self.control.upsert_room(room).await?;
                applied = true;
            }
        }

        Ok(LearnedPersonaReport {
            scope,
            messages_analyzed,
            summary,
            suggested_persona_instructions,
            suggested_room_instructions,
            applied,
        })
    }

    /// Returns the active session state for a room, if any.
    pub async fn room_session(&self, room_id: &str) -> Result<Option<RoomSession>, AgentError> {
        Ok(self.memory.get_room_session(room_id).await?)
    }

    /// Resets a room's active tutoring session back to `idle`.
    pub async fn reset_room_session(&self, room_id: &str) -> Result<RoomSession, AgentError> {
        Ok(self
            .memory
            .upsert_room_session(RoomSession {
                room_id: room_id.to_string(),
                mode: SessionMode::Idle,
                active_topic_id: None,
                topic_selection: None,
                state_note: String::new(),
                started_at_epoch_ms: 0,
                updated_at_epoch_ms: now_epoch_ms(),
            })
            .await?)
    }

    /// Pauses an active tutorial/quiz session while preserving `active_topic_id` and `state_note`.
    pub async fn pause_room_tutorial(&self, room_id: &str) -> Result<RoomSession, AgentError> {
        let existing = self.memory.get_room_session(room_id).await?;
        let (active_topic_id, topic_selection, state_note, started_at_epoch_ms) = match existing {
            Some(s) => (
                s.active_topic_id,
                s.topic_selection,
                s.state_note,
                s.started_at_epoch_ms,
            ),
            None => (None, None, String::new(), 0),
        };
        Ok(self
            .memory
            .upsert_room_session(RoomSession {
                room_id: room_id.to_string(),
                mode: SessionMode::Paused,
                active_topic_id,
                topic_selection,
                state_note,
                started_at_epoch_ms,
                updated_at_epoch_ms: now_epoch_ms(),
            })
            .await?)
    }

    /// Resumes a paused tutorial session back to `tutorial` while keeping `active_topic_id` and `state_note`.
    pub async fn resume_room_tutorial(&self, room_id: &str) -> Result<RoomSession, AgentError> {
        let existing = self.memory.get_room_session(room_id).await?;
        let (active_topic_id, topic_selection, state_note, started_at_epoch_ms) = match existing {
            Some(s) => (
                s.active_topic_id,
                s.topic_selection,
                s.state_note,
                s.started_at_epoch_ms,
            ),
            None => (None, None, String::new(), 0),
        };
        Ok(self
            .memory
            .upsert_room_session(RoomSession {
                room_id: room_id.to_string(),
                mode: SessionMode::Tutorial,
                active_topic_id,
                topic_selection,
                state_note,
                started_at_epoch_ms,
                updated_at_epoch_ms: now_epoch_ms(),
            })
            .await?)
    }

    /// Restores a room session snapshot, or leaves the room idle if none existed.
    pub async fn restore_room_session(
        &self,
        room_id: &str,
        session: Option<RoomSession>,
    ) -> Result<(), AgentError> {
        let session = session.unwrap_or_else(|| RoomSession {
            room_id: room_id.to_string(),
            mode: SessionMode::Idle,
            active_topic_id: None,
            topic_selection: None,
            state_note: String::new(),
            started_at_epoch_ms: 0,
            updated_at_epoch_ms: now_epoch_ms(),
        });
        self.memory.upsert_room_session(session).await?;
        Ok(())
    }

    /// Processes a single inbound event.
    pub async fn handle_event(&self, event: InboundEvent) -> Result<AgentDecision, AgentError> {
        let mut actions = self.handle_batch(vec![event]).await?;
        Ok(actions.drain(..).next().unwrap_or(AgentDecision::Silent))
    }

    /// Proactively opens a tutorial session in a registered room on a local `Topic` or MCP syllabus topic.
    pub async fn start_tutorial(
        &self,
        room_id: &str,
        topic_ref: &str,
    ) -> Result<AgentDecision, AgentError> {
        self.start_tutorial_with_model(room_id, topic_ref, None)
            .await
    }

    /// Proactively opens a tutorial session with an optional per-schedule/per-tutorial `model_id` override.
    pub async fn start_tutorial_with_model(
        &self,
        room_id: &str,
        topic_ref: &str,
        model_id_override: Option<&str>,
    ) -> Result<AgentDecision, AgentError> {
        self.start_tutorial_internal(room_id, topic_ref, None, model_id_override, true)
            .await
    }

    /// Generates a tutorial reply without adding it to room history until delivery is confirmed.
    pub async fn generate_tutorial_with_model(
        &self,
        room_id: &str,
        topic_ref: &str,
        model_id_override: Option<&str>,
    ) -> Result<AgentDecision, AgentError> {
        self.start_tutorial_internal(room_id, topic_ref, None, model_id_override, false)
            .await
    }

    pub async fn generate_tutorial_with_selection(
        &self,
        room_id: &str,
        topic_ref: &str,
        selection: Option<&TopicSelection>,
        model_id_override: Option<&str>,
    ) -> Result<AgentDecision, AgentError> {
        self.start_tutorial_internal(room_id, topic_ref, selection, model_id_override, false)
            .await
    }

    pub async fn record_tutorial_delivery(
        &self,
        room_id: &str,
        accepted_chunks: &[String],
    ) -> Result<(), AgentError> {
        for content in accepted_chunks
            .iter()
            .filter(|chunk| {
                let trimmed = chunk.trim();
                !trimmed.is_empty() && !is_leaked_internal_text(trimmed)
            })
        {
            self.memory
                .append_room_message(NewRoomMessage {
                    room_id: room_id.to_string(),
                    external_message_id: None,
                    reply_to_message_id: None,
                    reply_to_excerpt: None,
                    sender_name: "Tutor".into(),
                    sender_id: None,
                    role: MessageRole::Assistant,
                    content: content.clone(),
                    created_at_epoch_ms: now_epoch_ms(),
                })
                .await?;
        }
        Ok(())
    }

    async fn start_tutorial_internal(
        &self,
        room_id: &str,
        topic_ref: &str,
        selection: Option<&TopicSelection>,
        model_id_override: Option<&str>,
        persist_reply: bool,
    ) -> Result<AgentDecision, AgentError> {
        let room = self
            .control
            .list_rooms()
            .await?
            .into_iter()
            .find(|r| r.id == room_id)
            .ok_or_else(|| AgentError::RoomNotFound(room_id.to_string()))?;

        if !room.enabled {
            return Err(AgentError::RoomDisabled(room.id));
        }

        let selected_topic_id = match selection {
            Some(TopicSelection::Saved { topic_id }) => topic_id.as_str(),
            _ => topic_ref,
        };
        let local_topic = self
            .control
            .list_topics()
            .await?
            .into_iter()
            .find(|t| t.id == selected_topic_id && t.enabled);
        if matches!(selection, Some(TopicSelection::Saved { .. })) && local_topic.is_none() {
            return Err(AgentError::TopicUnavailable(selected_topic_id.to_string()));
        }

        let note = match &local_topic {
            Some(t) => format!("Teaching {}: {}", t.subject, t.name),
            None => format!("Teaching syllabus topic: {topic_ref}"),
        };

        let previous_session = self.memory.get_room_session(&room.id).await?;
        let started_at_epoch_ms = now_epoch_ms();
        self.memory
            .upsert_room_session(RoomSession {
                room_id: room.id.clone(),
                mode: SessionMode::Tutorial,
                active_topic_id: Some(selected_topic_id.to_string()),
                topic_selection: selection.cloned(),
                state_note: note,
                started_at_epoch_ms,
                updated_at_epoch_ms: started_at_epoch_ms,
            })
            .await?;

        let result = async {
            let agent_config = self.control.get_agent_config().await?;
            let skills = self.control.list_skills().await?;
            let mut messages = ContextBuilder::build_tutorial_start(
                &room,
                &agent_config,
                &skills,
                local_topic.as_ref(),
                topic_ref,
                selection,
            );

            let tool_defs = self.tools.read().await.definitions();
            let tool_ctx = ToolContext {
                room_id: room.id.clone(),
                control: self.control.clone(),
                memory: self.memory.clone(),
            };

            let preferred_model_id = model_id_override
                .map(str::to_string)
                .or_else(|| room.model_id.clone());

            for _step in 0..self.max_steps {
                let response = self
                    .llm
                    .complete(LlmRequest {
                        messages: messages.clone(),
                        tools: tool_defs.clone(),
                        preferred_model_id: preferred_model_id.clone(),
                    })
                    .await?;

                if response.tool_calls.is_empty() {
                    let text = response.text.unwrap_or_default().trim().to_string();
                    if text.is_empty() || is_leaked_internal_text(&text) {
                        return Ok(AgentDecision::Silent);
                    }
                    return if persist_reply {
                        self.persist_and_reply(
                            &room.id,
                            text,
                            None,
                            agent_config.reply_footer.as_deref(),
                        )
                        .await
                    } else {
                        Ok(self.reply_decision(text, None, agent_config.reply_footer.as_deref()))
                    };
                }

                messages.push(LlmMessage::assistant(
                    response.text.unwrap_or_default(),
                    response.tool_calls.clone(),
                ));

                for call in response.tool_calls {
                    let exec_res = {
                        let guard = self.tools.read().await;
                        guard.execute(&call.name, call.arguments, &tool_ctx).await
                    };
                    match exec_res {
                        Ok(ToolOutcome::Output(output)) => {
                            messages.push(LlmMessage::tool_result(call.call_id, output));
                        }
                        Ok(ToolOutcome::ReplyTo { text, .. }) => {
                            return if persist_reply {
                                self.persist_and_reply(
                                    &room.id,
                                    text,
                                    None,
                                    agent_config.reply_footer.as_deref(),
                                )
                                .await
                            } else {
                                Ok(self.reply_decision(
                                    text,
                                    None,
                                    agent_config.reply_footer.as_deref(),
                                ))
                            };
                        }
                        Ok(ToolOutcome::Silence | ToolOutcome::React { .. }) => {}
                        Err(AgentError::Tool(msg)) => {
                            messages.push(LlmMessage::tool_result(
                                call.call_id,
                                format!("Tool error: {msg}. Continue teaching directly."),
                            ));
                        }
                        Err(err) => return Err(err),
                    }
                }
            }

            Err(AgentError::MaxStepsReached(self.max_steps))
        }
        .await;

        if !matches!(
            &result,
            Ok(AgentDecision::Reply { chunks, .. }) if !chunks.is_empty()
        ) {
            self.restore_room_session(&room.id, previous_session)
                .await?;
        }

        result
    }

    /// Processes a burst of inbound events for the same `room_id` in one reasoning pass.
    pub async fn handle_batch(
        &self,
        events: Vec<InboundEvent>,
    ) -> Result<Vec<AgentDecision>, AgentError> {
        let Some(first) = events.first() else {
            return Ok(vec![AgentDecision::Silent]);
        };
        let room_id = first.room_id.clone();

        let room = self
            .control
            .list_rooms()
            .await?
            .into_iter()
            .find(|r| r.id == room_id)
            .ok_or_else(|| AgentError::RoomNotFound(room_id.clone()))?;

        if !room.enabled {
            return Err(AgentError::RoomDisabled(room.id));
        }

        for event in events {
            let (stored_content, reply_to_id, reply_to_excerpt) = format_inbound_for_memory(&event);
            self.memory
                .append_room_message(NewRoomMessage {
                    room_id: room.id.clone(),
                    external_message_id: event.external_message_id,
                    reply_to_message_id: reply_to_id,
                    reply_to_excerpt,
                    sender_name: event.sender_name,
                    sender_id: event.sender_id,
                    role: MessageRole::Student,
                    content: stored_content,
                    created_at_epoch_ms: event.timestamp_epoch_ms.unwrap_or_else(now_epoch_ms),
                })
                .await?;
        }

        self.run_turn_for_room(&room).await
    }

    /// Re-runs the agent turn if the latest persisted message in `room_id` is an
    /// unanswered student message within `max_age_ms`.
    pub async fn catch_up_room(
        &self,
        room_id: &str,
        max_age_ms: i64,
    ) -> Result<Vec<AgentDecision>, AgentError> {
        let Some(room) = self
            .control
            .list_rooms()
            .await?
            .into_iter()
            .find(|r| r.id == room_id)
        else {
            return Ok(vec![AgentDecision::Silent]);
        };
        if !room.enabled {
            return Ok(vec![AgentDecision::Silent]);
        }

        let recent = self.memory.recent_room_messages(&room.id, 1).await?;
        let Some(last) = recent.last() else {
            return Ok(vec![AgentDecision::Silent]);
        };
        if last.role != MessageRole::Student || last.content.trim().is_empty() {
            return Ok(vec![AgentDecision::Silent]);
        }
        if now_epoch_ms().saturating_sub(last.created_at_epoch_ms) > max_age_ms {
            return Ok(vec![AgentDecision::Silent]);
        }

        tracing::info!(room_id = %room.id, sender = %last.sender_name, "catching up unanswered student message");
        self.run_turn_for_room(&room).await
    }

    async fn run_turn_for_room(
        &self,
        room: &whatsapp_agent_core::Room,
    ) -> Result<Vec<AgentDecision>, AgentError> {
        let agent_config = self.control.get_agent_config().await?;
        let skills = self.control.list_skills().await?;
        let session = self.memory.get_room_session(&room.id).await?;
        let history = match session.as_ref() {
            Some(session)
                if session.mode != SessionMode::Idle && session.started_at_epoch_ms > 0 =>
            {
                self.memory
                    .room_messages_since(&room.id, session.started_at_epoch_ms)
                    .await?
            }
            _ => {
                self.memory
                    .recent_room_messages(&room.id, self.history_limit)
                    .await?
            }
        };

        let mut messages =
            ContextBuilder::build(room, &agent_config, &skills, session.as_ref(), &history);
        let tool_defs = self.tools.read().await.definitions();
        let tool_ctx = ToolContext {
            room_id: room.id.clone(),
            control: self.control.clone(),
            memory: self.memory.clone(),
        };

        let preferred_model_id = room.model_id.clone();

        for _step in 0..self.max_steps {
            let response = self
                .llm
                .complete(LlmRequest {
                    messages: messages.clone(),
                    tools: tool_defs.clone(),
                    preferred_model_id: preferred_model_id.clone(),
                })
                .await?;

            if response.tool_calls.is_empty() {
                let text = response.text.unwrap_or_default().trim().to_string();
                if text.is_empty() || is_leaked_internal_text(&text) {
                    tracing::debug!(room = %room.id, "treating empty or leaked internal text as Silent");
                    return Ok(vec![AgentDecision::Silent]);
                }
                let reply = self
                    .persist_and_reply(&room.id, text, None, agent_config.reply_footer.as_deref())
                    .await?;
                return Ok(vec![reply]);
            }

            messages.push(LlmMessage::assistant(
                response.text.unwrap_or_default(),
                response.tool_calls.clone(),
            ));

            let mut terminal_actions = Vec::new();
            let mut seen_reply_targets = std::collections::HashSet::new();
            let mut silent_requested = false;

            for call in response.tool_calls {
                tracing::debug!(tool = %call.name, room = %room.id, "executing agent tool");
                let exec_res = {
                    let guard = self.tools.read().await;
                    guard.execute(&call.name, call.arguments, &tool_ctx).await
                };
                match exec_res {
                    Ok(ToolOutcome::Silence) => {
                        silent_requested = true;
                    }
                    Ok(ToolOutcome::ReplyTo {
                        target_message_id,
                        text,
                    }) => {
                        if !seen_reply_targets.insert(target_message_id.clone()) {
                            tracing::debug!(target = %target_message_id, "skipping duplicate reply_to_message in same turn");
                            continue;
                        }
                        let reply = self
                            .persist_and_reply(
                                &room.id,
                                text,
                                Some(target_message_id),
                                agent_config.reply_footer.as_deref(),
                            )
                            .await?;
                        terminal_actions.push(reply);
                    }
                    Ok(ToolOutcome::React {
                        target_message_id,
                        emoji,
                    }) => {
                        terminal_actions.push(AgentDecision::React {
                            target_message_id,
                            emoji,
                        });
                    }
                    Ok(ToolOutcome::Output(output)) => {
                        messages.push(LlmMessage::tool_result(call.call_id, output));
                    }
                    Err(AgentError::Tool(msg)) => {
                        tracing::warn!(tool = %call.name, error = %msg, "tool error fed back to llm");
                        messages.push(LlmMessage::tool_result(
                            call.call_id,
                            format!("Tool error: {msg}. Adjust your arguments or reply directly."),
                        ));
                    }
                    Err(err) => return Err(err),
                }
            }

            if !terminal_actions.is_empty() {
                terminal_actions.truncate(agent_config.max_actions_per_turn);
                return Ok(terminal_actions);
            }
            if silent_requested {
                return Ok(vec![AgentDecision::Silent]);
            }
        }

        Err(AgentError::MaxStepsReached(self.max_steps))
    }

    async fn persist_and_reply(
        &self,
        room_id: &str,
        text: String,
        reply_to_message_id: Option<String>,
        reply_footer: Option<&str>,
    ) -> Result<AgentDecision, AgentError> {
        if is_leaked_internal_text(&text) {
            tracing::debug!(room = %room_id, "skipping leaked internal assistant text");
            return Ok(AgentDecision::Silent);
        }
        let formatted = Self::formatted_reply(&text, reply_footer);
        if formatted.trim().is_empty() || is_leaked_internal_text(&formatted) {
            tracing::debug!(room = %room_id, "skipping leaked internal assistant text after formatting");
            return Ok(AgentDecision::Silent);
        }
        self.memory
            .append_room_message(NewRoomMessage {
                room_id: room_id.to_string(),
                external_message_id: None,
                reply_to_message_id: reply_to_message_id.clone(),
                reply_to_excerpt: None,
                sender_name: "Tutor".into(),
                sender_id: None,
                role: MessageRole::Assistant,
                content: formatted.clone(),
                created_at_epoch_ms: now_epoch_ms(),
            })
            .await?;

        Ok(Self::reply_from_formatted(formatted, reply_to_message_id))
    }

    fn reply_decision(
        &self,
        text: String,
        reply_to_message_id: Option<String>,
        reply_footer: Option<&str>,
    ) -> AgentDecision {
        if is_leaked_internal_text(&text) {
            return AgentDecision::Silent;
        }
        let formatted = Self::formatted_reply(&text, reply_footer);
        if formatted.trim().is_empty() || is_leaked_internal_text(&formatted) {
            return AgentDecision::Silent;
        }
        Self::reply_from_formatted(formatted, reply_to_message_id)
    }

    fn formatted_reply(text: &str, reply_footer: Option<&str>) -> String {
        let mut formatted = format_for_chat(text);
        if let Some(footer) = reply_footer.map(str::trim).filter(|f| !f.is_empty()) {
            formatted.push_str("\n\n");
            formatted.push_str(footer);
        }
        formatted
    }

    fn reply_from_formatted(
        formatted: String,
        reply_to_message_id: Option<String>,
    ) -> AgentDecision {
        let chunks = chunk_reply(&formatted, DEFAULT_MAX_CHUNK_CHARS);
        AgentDecision::Reply {
            chunks,
            reply_to_message_id,
        }
    }
}

fn is_leaked_internal_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first_line = trimmed
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '`' || c == '[' || c == ']' || c == '"' || c == '\'')
        .to_ascii_lowercase();

    if first_line == "stay_silent"
        || first_line.starts_with("stay_silent(")
        || first_line.starts_with("stay_silent:")
        || first_line == "silent"
    {
        return true;
    }

    // Catch obvious leaked tool-call/reasoning scaffolding.
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("tool_call:")
        || lower.starts_with("tool_calls:")
        || lower.starts_with("thought:")
        || lower.starts_with("reasoning:")
}

fn format_inbound_for_memory(event: &InboundEvent) -> (String, Option<String>, Option<String>) {
    if let Some(ref reaction) = event.reaction {
        return (
            format!(
                "[reacted {} to {}]",
                reaction.emoji, reaction.target_message_id
            ),
            Some(reaction.target_message_id.clone()),
            None,
        );
    }

    let mut parts = Vec::new();
    if event.is_bot_mentioned {
        parts.push("[MENTIONED]".to_string());
    }
    for att in &event.attachments {
        let mut desc = format!("ATTACHMENT:{}", att.kind.as_str());
        if let Some(ref cap) = att.caption
            && !cap.trim().is_empty()
        {
            desc.push_str(&format!(" caption=\"{}\"", cap.trim()));
        }
        if let Some(ref sum) = att.summary
            && !sum.trim().is_empty()
        {
            desc.push_str(&format!(" summary=\"{}\"", sum.trim()));
        }
        parts.push(format!("[{desc}]"));
    }
    if !event.content.trim().is_empty() {
        parts.push(event.content.trim().to_string());
    }

    let reply_to_id = event.reply_to.as_ref().map(|q| q.message_id.clone());
    let reply_to_excerpt = event
        .reply_to
        .as_ref()
        .map(|q| format!("{}: {}", q.sender_name, q.excerpt));

    (parts.join(" "), reply_to_id, reply_to_excerpt)
}

/// Normalizes markdown/LaTeX-heavy LLM text into clean, human WhatsApp chat formatting.
pub fn format_for_chat(text: &str) -> String {
    let mut s = text
        // Remove em-dashes and en-dashes so replies read like natural chat messages.
        .replace(" — ", ", ")
        .replace('—', ", ")
        .replace(" – ", " - ")
        .replace('–', "-")
        // Convert Markdown formatting to WhatsApp syntax.
        .replace("**", "*")
        .replace("__", "*")
        .replace("~~", "~");

    s = replace_markdown_links(&s);
    s = normalize_latex_math(&s);

    let raw_lines = s
        .lines()
        .filter(|line| {
            let t = line.trim();
            t != "---" && t != "***" && !is_markdown_table_separator(t)
        })
        .map(flatten_markdown_table_row)
        .collect::<Vec<_>>();

    let normalized = raw_lines
        .into_iter()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("#### ") {
                format!("*{rest}*")
            } else if let Some(rest) = trimmed.strip_prefix("### ") {
                format!("*{rest}*")
            } else if let Some(rest) = trimmed.strip_prefix("## ") {
                format!("*{rest}*")
            } else if let Some(rest) = trimmed.strip_prefix("# ") {
                format!("*{rest}*")
            } else {
                line.trim_end().to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    let compact = collapse_blank_lines(&normalized);
    let without_canned_opening = strip_canned_opening(&compact);
    strip_trailing_ai_offers(&without_canned_opening)
}

fn strip_canned_opening(text: &str) -> String {
    let trimmed = text.trim_start();
    const OPENING: &str = "no wahala";
    if !trimmed
        .get(..OPENING.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(OPENING))
    {
        return text.to_string();
    }

    let remainder = &trimmed[OPENING.len()..];
    let Some(end_of_greeting) = remainder.find(['.', '!', '?', '\n']) else {
        return String::new();
    };
    remainder[end_of_greeting + 1..].trim_start().to_string()
}

fn is_markdown_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('|') {
        return false;
    }
    let inner = t.trim_matches('|').trim();
    !inner.is_empty()
        && inner
            .chars()
            .all(|c| c == '-' || c == ':' || c == '|' || c.is_whitespace())
}

fn flatten_markdown_table_row(line: &str) -> String {
    let t = line.trim();
    if !t.contains('|') {
        return line.to_string();
    }
    let looks_like_table = t.starts_with('|') || t.matches('|').count() >= 2;
    if !looks_like_table {
        return line.to_string();
    }
    let cells = t
        .trim_matches('|')
        .split('|')
        .map(|c| c.trim())
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>();
    if cells.is_empty() {
        return String::new();
    }
    if cells.len() == 1 {
        return cells[0].to_string();
    }
    cells.join(" - ")
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut last_blank = false;
    for line in text.lines() {
        let is_blank = line.trim().is_empty();
        if is_blank {
            if !last_blank && !out.is_empty() {
                out.push("");
            }
            last_blank = true;
        } else {
            out.push(line);
            last_blank = false;
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

fn strip_trailing_ai_offers(text: &str) -> String {
    const OFFER_PREFIXES: &[&str] = &[
        "want me to ",
        "would you like me to ",
        "would you like ",
        "do you want me to ",
        "do you want ",
        "should i ",
        "shall i ",
        "let me know if ",
        "feel free to ",
        "don't hesitate to ",
        "do not hesitate to ",
        "hope this helps",
        "hope that helps",
        "if you have any question",
        "if you have any other question",
        "if you need any ",
        "say the word",
        "just say the word",
    ];
    const TRAILING_CLAUSE_MARKERS: &[&str] = &[
        ", or say the word",
        ", or just say the word",
        ", or let me know",
        ", or feel free",
    ];

    let mut current = text.trim().to_string();
    loop {
        let trimmed = current.trim_end();
        // Strip trailing ", or say the word..." style clauses attached to a sentence.
        let lower_full = trimmed.to_ascii_lowercase();
        if let Some((idx, _)) = TRAILING_CLAUSE_MARKERS
            .iter()
            .filter_map(|m| lower_full.rfind(m).map(|pos| (pos, *m)))
            .max_by_key(|(pos, _)| *pos)
            && idx > 0
        {
            let mut cut = trimmed[..idx].trim_end().to_string();
            if !cut.ends_with(['.', '!', '?']) {
                cut.push('.');
            }
            current = cut;
            continue;
        }

        // Check the last sentence (after the final newline or ". " / "! " / "? ").
        let split_pos = [
            trimmed.rfind('\n').map(|i| i + 1),
            trimmed.rfind(". ").map(|i| i + 2),
            trimmed.rfind("! ").map(|i| i + 2),
            trimmed.rfind("? ").map(|i| i + 2),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);

        let last_sentence = trimmed[split_pos..].trim();
        let lower = last_sentence.to_ascii_lowercase();
        let is_offer = OFFER_PREFIXES.iter().any(|p| lower.starts_with(p));
        if is_offer && split_pos > 0 {
            current = trimmed[..split_pos].trim_end().to_string();
            continue;
        }
        break;
    }
    current
}

fn replace_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_bracket) = rest.find('[') {
        out.push_str(&rest[..open_bracket]);
        let after_bracket = &rest[open_bracket + 1..];
        if let Some(close_bracket) = after_bracket.find("](") {
            let label = &after_bracket[..close_bracket];
            let after_paren = &after_bracket[close_bracket + 2..];
            if let Some(close_paren) = after_paren.find(')') {
                let url = after_paren[..close_paren].trim();
                if url.starts_with("http://") || url.starts_with("https://") {
                    if label.trim().is_empty() || label.trim() == url {
                        out.push_str(url);
                    } else {
                        out.push_str(label.trim());
                        out.push_str(" (");
                        out.push_str(url);
                        out.push(')');
                    }
                    rest = &after_paren[close_paren + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_bracket;
    }
    out.push_str(rest);
    out
}

fn normalize_latex_math(input: &str) -> String {
    let mut s = input
        .replace("$$", "")
        .replace("\\times", "×")
        .replace("\\div", "÷")
        .replace("\\cdot", "·")
        .replace("\\pm", "±")
        .replace("\\approx", "≈")
        .replace("\\neq", "≠")
        .replace("\\leq", "≤")
        .replace("\\geq", "≥")
        .replace("\\rightarrow", "→")
        .replace("\\to", "→")
        .replace("\\lambda", "λ")
        .replace("\\Delta", "Δ")
        .replace("\\pi", "π")
        .replace("\\theta", "θ")
        .replace("\\alpha", "α")
        .replace("\\beta", "β")
        .replace("\\gamma", "γ")
        .replace("\\omega", "ω")
        .replace("\\Omega", "Ω")
        .replace("\\mu", "μ")
        .replace("\\infty", "∞")
        .replace("^\\circ", "°")
        .replace("\\degree", "°")
        .replace("^{-1}", "⁻¹")
        .replace("^{-2}", "⁻²")
        .replace("^{-3}", "⁻³")
        .replace("^2", "²")
        .replace("^3", "³")
        .replace("\\sqrt{", "√(");

    // Strip inline $...$ wrappers without touching currency like $50.
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$'
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '$' || c == '\n')
        {
            let end = i + 1 + rel_end;
            if chars[end] == '$' && end > i + 1 {
                let inner: String = chars[i + 1..end].iter().collect();
                let looks_like_currency = inner
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.' || c == ',');
                if !looks_like_currency {
                    out.push_str(inner.trim());
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    s = out;
    s
}

/// Splits long tutor responses into natural chat-sized chunks.
pub fn chunk_reply(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(120);
    let mut chunks = Vec::new();
    let mut current = String::new();

    let paragraphs = text
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .flat_map(|p| split_oversized_unit(p, max_chars))
        .collect::<Vec<_>>();

    for para in paragraphs {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if current.is_empty() {
            current.push_str(para);
        } else if current.len() + 2 + para.len() <= max_chars {
            current.push_str("\n\n");
            current.push_str(para);
        } else {
            chunks.push(std::mem::take(&mut current));
            current.push_str(para);
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    let mut chunks = chunks
        .into_iter()
        .map(|c| collapse_blank_lines(c.trim()))
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>();

    const MAX_CHAT_CHUNKS: usize = 4;
    if chunks.len() > MAX_CHAT_CHUNKS {
        let mut merged = chunks.split_off(MAX_CHAT_CHUNKS - 1).join("\n\n");
        let hard_limit = max_chars.saturating_mul(2);
        if merged.len() > hard_limit {
            let mut cut = hard_limit;
            while cut > 0 && !merged.is_char_boundary(cut) {
                cut -= 1;
            }
            merged.truncate(cut);
            merged.push_str("...");
        }
        chunks.push(merged);
    }

    chunks
}

fn split_oversized_unit(text: &str, max_chars: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if text.len() <= max_chars {
        return vec![text.to_string()];
    }

    let line_blocks = split_lines_preserving_lists(text);
    if line_blocks.len() > 1 {
        let mut out = Vec::new();
        let mut current = String::new();
        for block in line_blocks {
            let block = block.trim();
            if block.is_empty() {
                continue;
            }
            if block.len() > max_chars {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                out.extend(split_by_sentences_or_hard(block, max_chars));
                continue;
            }
            if current.is_empty() {
                current.push_str(block);
            } else if current.len() + 1 + block.len() <= max_chars {
                current.push('\n');
                current.push_str(block);
            } else {
                out.push(std::mem::take(&mut current));
                current.push_str(block);
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
        if !out.is_empty() {
            return out;
        }
    }

    split_by_sentences_or_hard(text, max_chars)
}

fn split_lines_preserving_lists(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        return vec![text.to_string()];
    }

    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut current_is_list = false;

    for line in lines {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
                current_is_list = false;
            }
            continue;
        }
        let is_list = is_list_like_line(trimmed);
        if current.is_empty() {
            current.push_str(trimmed);
            current_is_list = is_list;
        } else if current_is_list && is_list {
            current.push('\n');
            current.push_str(trimmed);
        } else {
            blocks.push(std::mem::take(&mut current));
            current.push_str(trimmed);
            current_is_list = is_list;
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

fn is_list_like_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("> ")
        || (t.chars().next().is_some_and(|c| c.is_ascii_digit())
            && t.chars()
                .find(|c| !c.is_ascii_digit())
                .is_some_and(|c| c == '.' || c == ')'))
}

fn split_by_sentences_or_hard(text: &str, max_chars: usize) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for &(char_idx, ch) in &chars {
        let is_end = matches!(ch, '.' | '!' | '?' | '\n');
        if !is_end {
            continue;
        }
        let mut end = char_idx + ch.len_utf8();
        while end < text.len() && text[end..].starts_with(['"', '\'', ')', ']']) {
            let c = text[end..].chars().next().unwrap();
            end += c.len_utf8();
        }
        let next_is_boundary = end >= text.len()
            || text[end..].starts_with(char::is_whitespace);
        if next_is_boundary {
            let piece = text[start..end].trim();
            if !piece.is_empty() {
                sentences.push(piece.to_string());
            }
            start = end;
            while start < text.len() && text[start..].starts_with(char::is_whitespace) {
                let c = text[start..].chars().next().unwrap();
                start += c.len_utf8();
            }
        }
    }
    if start < text.len() {
        let tail = text[start..].trim();
        if !tail.is_empty() {
            sentences.push(tail.to_string());
        }
    }

    if sentences.len() <= 1 {
        return hard_split(text, max_chars);
    }

    let mut out = Vec::new();
    let mut current = String::new();
    for sentence in sentences {
        if sentence.len() > max_chars {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            out.extend(hard_split(&sentence, max_chars));
            continue;
        }
        if current.is_empty() {
            current.push_str(&sentence);
        } else if current.len() + 1 + sentence.len() <= max_chars {
            current.push(' ');
            current.push_str(&sentence);
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(&sentence);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn hard_split(text: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if word.len() > max_chars {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let mut buf = String::new();
            for ch in word.chars() {
                if buf.len() + ch.len_utf8() > max_chars && !buf.is_empty() {
                    out.push(std::mem::take(&mut buf));
                }
                buf.push(ch);
            }
            if !buf.is_empty() {
                out.push(buf);
            }
            continue;
        }
        if current.is_empty() {
            current.push_str(word);
        } else if current.len() + 1 + word.len() <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use serde_json::json;
    use whatsapp_agent_core::{
        AttachmentKind, ChangeNotifier, ControlChangeEvent, CoreError, Room, RoomKind, Topic,
    };
    use whatsapp_agent_store_sqlite::SqliteStore;

    use super::*;
    use crate::llm::{LlmResponse, LlmToolCall};

    struct NoopNotifier;

    #[async_trait]
    impl ChangeNotifier for NoopNotifier {
        async fn notify(&self, _event: ControlChangeEvent) -> Result<(), CoreError> {
            Ok(())
        }
    }

    struct MockLlm {
        responses: Mutex<VecDeque<LlmResponse>>,
    }

    impl MockLlm {
        fn new(responses: Vec<LlmResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
            }
        }
    }

    #[async_trait]
    impl LlmProvider for MockLlm {
        async fn complete(&self, _request: LlmRequest) -> Result<LlmResponse, AgentError> {
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("mock llm response available"))
        }
    }

    async fn setup_store_and_room() -> (Arc<ControlService>, Arc<SqliteStore>) {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: whatsapp_agent_core::InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();
        control
            .upsert_topic(Topic {
                id: "phy-motion".into(),
                name: "Motion".into(),
                subject: "Physics".into(),
                description: "Equations of uniformly accelerated motion".into(),
                syllabus_notes: "v = u + at, s = ut + 0.5at^2".into(),
                enabled: true,
            })
            .await
            .unwrap();
        (control, store)
    }

    #[tokio::test]
    async fn stay_silent_returns_silent_without_saving_assistant_reply() {
        let (control, store) = setup_store_and_room().await;
        let llm = Arc::new(MockLlm::new(vec![LlmResponse {
            text: None,
            tool_calls: vec![LlmToolCall {
                call_id: "c1".into(),
                name: "stay_silent".into(),
                arguments: json!({ "reason": "casual student greeting" }),
            }],
        }]));

        let runner = AgentRunner::new(control, store.clone(), llm);
        let decision = runner
            .handle_event(InboundEvent {
                room_id: "jamb-sci".into(),
                sender_name: "Tunde".into(),
                content: "Good morning guys!".into(),
                external_message_id: Some("m-1".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(decision, AgentDecision::Silent);
        let history = store.recent_room_messages("jamb-sci", 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].role, MessageRole::Student);
    }

    #[tokio::test]
    async fn leaked_stay_silent_text_is_not_sent_or_saved() {
        let (control, store) = setup_store_and_room().await;
        let llm = Arc::new(MockLlm::new(vec![LlmResponse {
            text: Some(
                "stay_silent\nThe tutor just dropped two questions and is waiting for answers."
                    .into(),
            ),
            tool_calls: vec![],
        }]));

        let runner = AgentRunner::new(control, store.clone(), llm);
        let decision = runner
            .handle_event(InboundEvent {
                room_id: "jamb-sci".into(),
                sender_name: "Kristency".into(),
                content: "??".into(),
                external_message_id: Some("m-2".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(decision, AgentDecision::Silent);
        let history = store.recent_room_messages("jamb-sci", 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].role, MessageRole::Student);
    }

    #[tokio::test]
    async fn batch_burst_collects_multiple_targeted_actions() {
        let (control, store) = setup_store_and_room().await;
        let llm = Arc::new(MockLlm::new(vec![LlmResponse {
            text: None,
            tool_calls: vec![
                LlmToolCall {
                    call_id: "c1".into(),
                    name: "react_to_message".into(),
                    arguments: json!({ "target_message_id": "m-1", "emoji": "✅" }),
                },
                LlmToolCall {
                    call_id: "c2".into(),
                    name: "reply_to_message".into(),
                    arguments: json!({
                        "target_message_id": "m-2",
                        "text": "Use v = u + at here."
                    }),
                },
            ],
        }]));

        let runner = AgentRunner::new(control, store, llm);
        let actions = runner
            .handle_batch(vec![
                InboundEvent {
                    room_id: "jamb-sci".into(),
                    sender_name: "Ada".into(),
                    content: "Answer is 20 m/s".into(),
                    external_message_id: Some("m-1".into()),
                    ..Default::default()
                },
                InboundEvent {
                    room_id: "jamb-sci".into(),
                    sender_name: "Kemi".into(),
                    content: "Solve #14 please".into(),
                    external_message_id: Some("m-2".into()),
                    is_bot_mentioned: true,
                    attachments: vec![Attachment {
                        kind: AttachmentKind::Image,
                        caption: Some("JAMB 2023 Physics Q14".into()),
                        summary: Some("Car accelerates at 4 m/s^2 from rest for 5s".into()),
                    }],
                    ..Default::default()
                },
            ])
            .await
            .unwrap();

        assert_eq!(actions.len(), 2);
        assert_eq!(
            actions[0],
            AgentDecision::React {
                target_message_id: "m-1".into(),
                emoji: "✅".into()
            }
        );
        assert_eq!(
            actions[1],
            AgentDecision::Reply {
                chunks: vec!["Use v = u + at here.".into()],
                reply_to_message_id: Some("m-2".into()),
            }
        );
    }

    #[test]
    fn format_for_chat_converts_markdown_to_whatsapp_style() {
        let raw = "### Formula\nUse **v = u + at** here — and not ~~wrong~~.\nWave speed: $v = f \\lambda$, accel $a = 10\\text{ m/s}^2$ or m s^{-2}, 6 \\times 10^2.\nSee [JambMax](https://jambmax.com) for $50.";
        let formatted = format_for_chat(raw);
        assert!(!formatted.contains('—'));
        assert!(!formatted.contains("~~"));
        assert!(!formatted.contains("**"));
        assert!(formatted.contains("*Formula*"));
        assert!(formatted.contains("*v = u + at* here, and not ~wrong~."));
        assert!(formatted.contains("λ"));
        assert!(formatted.contains("6 × 10²"));
        assert!(formatted.contains("m s⁻²"));
        assert!(formatted.contains("JambMax (https://jambmax.com)"));
        assert!(formatted.contains("$50."));

        let with_offer = "Use my five to learn the pattern, then switch to real past Qs for exam temper. Want me to show you how JAMB hides it inside a real combined question?";
        assert_eq!(
            format_for_chat(with_offer),
            "Use my five to learn the pattern, then switch to real past Qs for exam temper."
        );

        let with_say_the_word =
            "Solve any of them and drop your working, or say the word and I set 5 harder ones.";
        assert_eq!(
            format_for_chat(with_say_the_word),
            "Solve any of them and drop your working."
        );
    }

    #[tokio::test]
    async fn rejects_unregistered_and_disabled_rooms_before_touching_llm() {
        let (control, store) = setup_store_and_room().await;
        control
            .upsert_room(Room {
                id: "disabled-room".into(),
                channel: "whatsapp".into(),
                external_id: "456@g.us".into(),
                kind: RoomKind::Group,
                name: "Disabled".into(),
                subject_track: None,
                interaction_mode: whatsapp_agent_core::InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: false,
            })
            .await
            .unwrap();

        let llm = Arc::new(MockLlm::new(vec![]));
        let runner = AgentRunner::new(control, store, llm);

        let missing_err = runner
            .handle_event(InboundEvent {
                room_id: "unknown-dm".into(),
                sender_name: "Stranger".into(),
                content: "Hi".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(missing_err, AgentError::RoomNotFound(_)));

        let disabled_err = runner
            .handle_event(InboundEvent {
                room_id: "disabled-room".into(),
                sender_name: "Student".into(),
                content: "Hi".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(disabled_err, AgentError::RoomDisabled(_)));
    }

    #[tokio::test]
    async fn recovers_from_unknown_tool_error_and_completes_reply() {
        let (control, store) = setup_store_and_room().await;
        let llm = Arc::new(MockLlm::new(vec![
            LlmResponse {
                text: None,
                tool_calls: vec![LlmToolCall {
                    call_id: "c1".into(),
                    name: "nonexistent_tool".into(),
                    arguments: json!({}),
                }],
            },
            LlmResponse {
                text: Some("Here is the direct explanation.".into()),
                tool_calls: vec![],
            },
        ]));

        let runner = AgentRunner::new(control, store, llm);
        let decision = runner
            .handle_event(InboundEvent {
                room_id: "jamb-sci".into(),
                sender_name: "Ada".into(),
                content: "Explain inertia".into(),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(
            decision,
            AgentDecision::Reply {
                chunks: vec!["Here is the direct explanation.".into()],
                reply_to_message_id: None,
            }
        );
    }

    #[tokio::test]
    async fn aborts_with_max_steps_reached_on_infinite_tool_loop() {
        let (control, store) = setup_store_and_room().await;
        let repeated = (0..DEFAULT_MAX_STEPS)
            .map(|i| LlmResponse {
                text: None,
                tool_calls: vec![LlmToolCall {
                    call_id: format!("c{i}"),
                    name: "lookup_topics".into(),
                    arguments: json!({}),
                }],
            })
            .collect();

        let runner = AgentRunner::new(control, store, Arc::new(MockLlm::new(repeated)));
        let err = runner
            .handle_event(InboundEvent {
                room_id: "jamb-sci".into(),
                sender_name: "Ada".into(),
                content: "Loop test".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();

        assert!(matches!(
            err,
            AgentError::MaxStepsReached(DEFAULT_MAX_STEPS)
        ));
    }

    #[tokio::test]
    async fn start_tutorial_sets_session_and_persists_opening_lesson() {
        let (control, store) = setup_store_and_room().await;
        let llm = Arc::new(MockLlm::new(vec![LlmResponse {
            text: Some("Good evening class! Today we are covering *Motion*.\n\nVelocity is speed with direction. Any questions so far?".into()),
            tool_calls: vec![],
        }]));

        let runner = AgentRunner::new(control, store.clone(), llm);
        let selection = TopicSelection::Catalog {
            exam_code: "JAMB".into(),
            subject_slug: "physics".into(),
            topic_slug: "motion".into(),
            subtopic_slug: Some("equations-of-motion".into()),
        };
        let decision = runner
            .start_tutorial_internal(
                "jamb-sci",
                "JAMB Physics: Motion",
                Some(&selection),
                None,
                true,
            )
            .await
            .unwrap();

        assert!(matches!(decision, AgentDecision::Reply { .. }));
        let session = store.get_room_session("jamb-sci").await.unwrap().unwrap();
        assert_eq!(session.mode, SessionMode::Tutorial);
        assert_eq!(
            session.active_topic_id.as_deref(),
            Some("JAMB Physics: Motion")
        );
        assert_eq!(session.topic_selection.as_ref(), Some(&selection));

        runner.pause_room_tutorial("jamb-sci").await.unwrap();
        let paused = store.get_room_session("jamb-sci").await.unwrap().unwrap();
        assert_eq!(paused.topic_selection.as_ref(), Some(&selection));
        runner.resume_room_tutorial("jamb-sci").await.unwrap();
        let resumed = store.get_room_session("jamb-sci").await.unwrap().unwrap();
        assert_eq!(resumed.topic_selection.as_ref(), Some(&selection));

        let history = store.recent_room_messages("jamb-sci", 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].role, MessageRole::Assistant);
    }

    #[test]
    fn format_for_chat_collapses_blank_lines_and_markdown_tables() {
        let input = "## Topic\n\n\n| Term | Meaning |\n| --- | --- |\n| Mass | Matter |\n\n\nNext line";
        let out = format_for_chat(input);
        assert!(out.contains("*Topic*"));
        assert!(out.contains("Term - Meaning"));
        assert!(out.contains("Mass - Matter"));
        assert!(!out.contains("\n\n\n"));
        assert!(!out.contains("| --- |"));
    }

    #[test]
    fn format_for_chat_removes_canned_no_wahala_greeting() {
        assert_eq!(
            format_for_chat("No wahala, Kristency. Bb × bb gives 50% bb offspring."),
            "Bb × bb gives 50% bb offspring."
        );
    }

    #[test]
    fn chunk_reply_splits_long_text_into_chat_sized_chunks() {
        let text = "Paragraph one is short.\n\nParagraph two is also short.\n\nParagraph three keeps going and should be split cleanly when combined with others because WhatsApp messages should feel like chat, not essays.";
        let chunks = chunk_reply(text, 80);
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|c| !c.trim().is_empty()));
        assert!(chunks.iter().all(|c| c.len() <= 240));
    }

    #[test]
    fn chunk_reply_preserves_option_blocks() {
        let text = "Try this one:\nA. 2 kg\nB. 20 kg\nC. 200 kg\nD. 0.5 kg";
        let chunks = chunk_reply(text, 120);
        let joined = chunks.join("\n");
        assert!(joined.contains("A. 2 kg"));
        assert!(joined.contains("B. 20 kg"));
        assert!(joined.contains("C. 200 kg"));
        assert!(joined.contains("D. 0.5 kg"));
    }

    #[test]
    fn leaked_internal_text_detection_catches_common_cases() {
        assert!(is_leaked_internal_text("stay_silent"));
        assert!(is_leaked_internal_text("stay_silent\nI should wait"));
        assert!(is_leaked_internal_text("thought: maybe wait"));
        assert!(is_leaked_internal_text("tool_call: something"));
        assert!(!is_leaked_internal_text("Mass is the amount of matter."));
    }

    #[tokio::test]
    async fn leaked_internal_text_is_not_persisted() {
        let (control, store) = setup_store_and_room().await;
        let runner = AgentRunner::new(
            control,
            store.clone(),
            Arc::new(MockLlm::new(vec![LlmResponse {
                text: Some("thought: I should stay quiet\nstay_silent".into()),
                tool_calls: vec![],
            }])),
        );

        let decision = runner
            .handle_event(InboundEvent {
                room_id: "jamb-sci".into(),
                sender_name: "Ada".into(),
                content: "hi".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(matches!(decision, AgentDecision::Silent));

        let history = store.recent_room_messages("jamb-sci", 10).await.unwrap();
        assert!(history.iter().all(|m| m.role != MessageRole::Assistant));
    }
}
