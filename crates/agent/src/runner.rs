use std::sync::Arc;

use serde::Serialize;
use whatsapp_agent_core::{
    Attachment, ControlService, MessageRole, NewRoomMessage, QuotedMessage, ReactionEvent,
    RoomMemoryStore,
};

use crate::context::ContextBuilder;
use crate::error::AgentError;
use crate::llm::{LlmMessage, LlmProvider, LlmRequest};
use crate::tool::{ToolContext, ToolOutcome, ToolRegistry, now_epoch_ms};

const DEFAULT_HISTORY_LIMIT: usize = 35;
const DEFAULT_MAX_STEPS: usize = 5;
const DEFAULT_MAX_CHUNK_CHARS: usize = 600;

/// Inbound event from any messaging channel (or CLI/API simulator).
#[derive(Debug, Clone, Default)]
pub struct InboundEvent {
    pub room_id: String,
    pub sender_name: String,
    pub content: String,
    pub external_message_id: Option<String>,
    pub reply_to: Option<QuotedMessage>,
    pub reaction: Option<ReactionEvent>,
    pub is_bot_mentioned: bool,
    pub attachments: Vec<Attachment>,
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

/// Bounded ReAct/tool-calling tutor runner scoped per registered `Room`.
pub struct AgentRunner {
    control: Arc<ControlService>,
    memory: Arc<dyn RoomMemoryStore>,
    llm: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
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
            tools: ToolRegistry::with_default_tutor_tools(),
            max_steps: DEFAULT_MAX_STEPS,
            history_limit: DEFAULT_HISTORY_LIMIT,
        }
    }

    /// Processes a single inbound event.
    pub async fn handle_event(&self, event: InboundEvent) -> Result<AgentDecision, AgentError> {
        let mut actions = self.handle_batch(vec![event]).await?;
        Ok(actions.drain(..).next().unwrap_or(AgentDecision::Silent))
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
                    role: MessageRole::Student,
                    content: stored_content,
                    created_at_epoch_ms: now_epoch_ms(),
                })
                .await?;
        }

        let agent_config = self.control.get_agent_config().await?;
        let skills = self.control.list_skills().await?;
        let session = self.memory.get_room_session(&room.id).await?;
        let history = self
            .memory
            .recent_room_messages(&room.id, self.history_limit)
            .await?;

        let mut messages = ContextBuilder::build(
            &room,
            &agent_config,
            &skills,
            session.as_ref(),
            &history,
        );
        let tool_defs = self.tools.definitions();
        let tool_ctx = ToolContext {
            room_id: room.id.clone(),
            control: self.control.clone(),
            memory: self.memory.clone(),
        };

        for _step in 0..self.max_steps {
            let response = self
                .llm
                .complete(LlmRequest {
                    messages: messages.clone(),
                    tools: tool_defs.clone(),
                })
                .await?;

            if response.tool_calls.is_empty() {
                let text = response.text.unwrap_or_default().trim().to_string();
                if text.is_empty() {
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
            let mut silent_requested = false;

            for call in response.tool_calls {
                tracing::debug!(tool = %call.name, room = %room.id, "executing agent tool");
                match self
                    .tools
                    .execute(&call.name, call.arguments, &tool_ctx)
                    .await
                {
                    Ok(ToolOutcome::Silence) => {
                        silent_requested = true;
                    }
                    Ok(ToolOutcome::ReplyTo {
                        target_message_id,
                        text,
                    }) => {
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
        let mut formatted = format_for_chat(&text);
        if let Some(footer) = reply_footer.map(str::trim).filter(|f| !f.is_empty()) {
            formatted.push_str("\n\n");
            formatted.push_str(footer);
        }
        self.memory
            .append_room_message(NewRoomMessage {
                room_id: room_id.to_string(),
                external_message_id: None,
                reply_to_message_id: reply_to_message_id.clone(),
                reply_to_excerpt: None,
                sender_name: "Tutor".into(),
                role: MessageRole::Assistant,
                content: formatted.clone(),
                created_at_epoch_ms: now_epoch_ms(),
            })
            .await?;

        let chunks = chunk_reply(&formatted, DEFAULT_MAX_CHUNK_CHARS);
        Ok(AgentDecision::Reply {
            chunks,
            reply_to_message_id,
        })
    }
}

fn format_inbound_for_memory(
    event: &InboundEvent,
) -> (String, Option<String>, Option<String>) {
    if let Some(ref reaction) = event.reaction {
        return (
            format!("[reacted {} to {}]", reaction.emoji, reaction.target_message_id),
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

/// Normalizes markdown-heavy LLM text into natural WhatsApp chat formatting.
pub fn format_for_chat(text: &str) -> String {
    let without_bold = text.replace("**", "*");
    without_bold
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("### ") {
                format!("*{rest}*")
            } else if let Some(rest) = trimmed.strip_prefix("## ") {
                format!("*{rest}*")
            } else if let Some(rest) = trimmed.strip_prefix("# ") {
                format!("*{rest}*")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Splits long tutor responses into natural chat-sized chunks by paragraph boundaries.
pub fn chunk_reply(text: &str, max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();

    for para in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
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
    chunks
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
        let raw = "### Formula\nUse **v = u + at** here.";
        assert_eq!(format_for_chat(raw), "*Formula*\nUse *v = u + at* here.");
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

        assert!(matches!(err, AgentError::MaxStepsReached(DEFAULT_MAX_STEPS)));
    }
}
