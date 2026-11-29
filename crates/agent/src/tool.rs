use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};
use whatsapp_agent_core::{ControlService, RoomMemoryStore, RoomSession, SessionMode};

use crate::error::AgentError;
use crate::llm::LlmToolDef;

/// Context passed to every tool execution.
#[derive(Clone)]
pub struct ToolContext {
    pub room_id: String,
    pub control: Arc<ControlService>,
    pub memory: Arc<dyn RoomMemoryStore>,
}

/// Result of executing a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolOutcome {
    Output(String),
    Silence,
    ReplyTo {
        target_message_id: String,
        text: String,
    },
    React {
        target_message_id: String,
        emoji: String,
    },
}

/// Pluggable capability invoked by `AgentRunner` during its reasoning loop.
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn parameters_schema(&self) -> Value;
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutcome, AgentError>;
}

/// Registry holding all tools available to the tutor agent.
#[derive(Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn with_default_tutor_tools() -> Self {
        let mut registry = Self::default();
        registry.register(Arc::new(StaySilentTool));
        registry.register(Arc::new(ReplyToMessageTool));
        registry.register(Arc::new(ReactToMessageTool));
        registry.register(Arc::new(LookupTopicsTool));
        registry.register(Arc::new(SetSessionStateTool));
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn definitions(&self) -> Vec<LlmToolDef> {
        self.tools
            .values()
            .map(|t| LlmToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters_schema(),
            })
            .collect()
    }

    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutcome, AgentError> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| AgentError::Tool(format!("unknown tool '{name}'")))?;
        tool.execute(args, ctx).await
    }
}

/// Explicit gatekeeping tool: lets the tutor stay silent on student banter or off-topic noise.
pub struct StaySilentTool;

#[async_trait]
impl Tool for StaySilentTool {
    fn name(&self) -> &'static str {
        "stay_silent"
    }

    fn description(&self) -> &'static str {
        "Choose not to reply when the message is casual student banter, greeting, or does not need tutor intervention."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "Brief internal reason for staying silent."
                }
            },
            "required": ["reason"]
        })
    }

    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        Ok(ToolOutcome::Silence)
    }
}

/// Sends a quote-reply targeting a specific student's message ID in a busy group.
pub struct ReplyToMessageTool;

#[async_trait]
impl Tool for ReplyToMessageTool {
    fn name(&self) -> &'static str {
        "reply_to_message"
    }

    fn description(&self) -> &'static str {
        "Quote-reply directly to a specific message ID (useful in busy groups so the student knows you are answering them)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "target_message_id": {
                    "type": "string",
                    "description": "The message ID (from [id:...]) to quote-reply to."
                },
                "text": {
                    "type": "string",
                    "description": "Your tutor reply text."
                }
            },
            "required": ["target_message_id", "text"]
        })
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let target_message_id = args
            .get("target_message_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AgentError::Tool("missing non-empty 'target_message_id'".into()))?
            .to_string();

        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AgentError::Tool("missing non-empty 'text'".into()))?
            .to_string();

        Ok(ToolOutcome::ReplyTo {
            target_message_id,
            text,
        })
    }
}

/// Sends an emoji reaction to a specific message ID instead of posting a full text reply.
pub struct ReactToMessageTool;

#[async_trait]
impl Tool for ReactToMessageTool {
    fn name(&self) -> &'static str {
        "react_to_message"
    }

    fn description(&self) -> &'static str {
        "React with a single emoji (e.g. '✅', '👏', '🔥') to a specific message ID instead of cluttering the group with text."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "target_message_id": {
                    "type": "string",
                    "description": "The message ID (from [id:...]) to react to."
                },
                "emoji": {
                    "type": "string",
                    "description": "Single emoji reaction, e.g. ✅ or 👏."
                }
            },
            "required": ["target_message_id", "emoji"]
        })
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let target_message_id = args
            .get("target_message_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AgentError::Tool("missing non-empty 'target_message_id'".into()))?
            .to_string();

        let emoji = args
            .get("emoji")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AgentError::Tool("missing non-empty 'emoji'".into()))?
            .to_string();

        Ok(ToolOutcome::React {
            target_message_id,
            emoji,
        })
    }
}

/// Looks up enabled curriculum topics configured in the control plane.
pub struct LookupTopicsTool;

#[async_trait]
impl Tool for LookupTopicsTool {
    fn name(&self) -> &'static str {
        "lookup_topics"
    }

    fn description(&self) -> &'static str {
        "List enabled JAMB syllabus topics and notes configured for tutoring."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "subject": {
                    "type": "string",
                    "description": "Optional subject filter, e.g. Physics or English."
                }
            }
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let filter = args
            .get("subject")
            .and_then(|v| v.as_str())
            .map(|s| s.to_lowercase());

        let topics = ctx
            .control
            .list_topics()
            .await?
            .into_iter()
            .filter(|t| t.enabled)
            .filter(|t| {
                filter
                    .as_ref()
                    .is_none_or(|f| t.subject.to_lowercase().contains(f))
            })
            .collect::<Vec<_>>();

        let payload = serde_json::to_string_pretty(&topics)
            .map_err(|e| AgentError::Tool(e.to_string()))?;
        Ok(ToolOutcome::Output(payload))
    }
}

/// Transitions the current room's tutoring session mode (`idle`, `tutorial`, `quiz`).
pub struct SetSessionStateTool;

#[async_trait]
impl Tool for SetSessionStateTool {
    fn name(&self) -> &'static str {
        "set_session_state"
    }

    fn description(&self) -> &'static str {
        "Update the room's active tutoring session mode (idle, tutorial, or quiz) and active topic."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["idle", "tutorial", "quiz"]
                },
                "active_topic_id": {
                    "type": ["string", "null"]
                },
                "state_note": {
                    "type": "string"
                }
            },
            "required": ["mode", "state_note"]
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let mode_str = args
            .get("mode")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AgentError::Tool("missing 'mode'".into()))?;
        let mode = match mode_str {
            "idle" => SessionMode::Idle,
            "tutorial" => SessionMode::Tutorial,
            "quiz" => SessionMode::Quiz,
            other => return Err(AgentError::Tool(format!("invalid mode '{other}'"))),
        };
        let active_topic_id = args
            .get("active_topic_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let state_note = args
            .get("state_note")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let session = ctx
            .memory
            .upsert_room_session(RoomSession {
                room_id: ctx.room_id.clone(),
                mode,
                active_topic_id,
                state_note,
                updated_at_epoch_ms: now_epoch_ms(),
            })
            .await?;

        let payload = serde_json::to_string(&session).map_err(|e| AgentError::Tool(e.to_string()))?;
        Ok(ToolOutcome::Output(payload))
    }
}

pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
