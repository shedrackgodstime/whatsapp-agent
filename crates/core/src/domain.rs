use serde::{Deserialize, Serialize};

/// High-level snapshot of control-plane configuration counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlStatus {
    pub providers: usize,
    pub models: usize,
    pub skills: usize,
    pub topics: usize,
    pub rooms: usize,
}

/// Configured LLM/service provider (e.g., OpenAI, Gemini, Anthropic, Ollama).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub enabled: bool,
}

/// Configured model bound to a `Provider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub provider_id: String,
    pub model_name: String,
    pub display_name: Option<String>,
    pub is_default: bool,
    pub enabled: bool,
}

/// Reusable capability or behavior module available to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub enabled: bool,
}

/// Subject or curriculum topic (e.g., JAMB Physics: Motion).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    pub id: String,
    pub name: String,
    pub subject: String,
    pub description: String,
    pub syllabus_notes: String,
    pub enabled: bool,
}

/// Allowed target room types. Direct messages (DMs) are intentionally excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomKind {
    Group,
    Channel,
}

impl RoomKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Channel => "channel",
        }
    }
}

/// Registered group or broadcast channel on a messaging transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub id: String,
    pub channel: String,
    pub external_id: String,
    pub kind: RoomKind,
    pub name: String,
    pub subject_track: Option<String>,
    pub enabled: bool,
}

/// Domain events emitted by `ControlService` when control-plane state changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlChangeEvent {
    ProvidersUpdated,
    ModelsUpdated,
    SkillsUpdated,
    TopicsUpdated,
    RoomsUpdated,
    AgentConfigUpdated,
}

/// Config-driven rules & persona controlling how the tutor agent behaves and formats replies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Custom persona/tone instructions (falls back to default tutor persona if empty).
    pub persona_instructions: String,
    /// Optional footer/ad/promo text appended to outbound tutor replies.
    pub reply_footer: Option<String>,
    /// Maximum actions (replies + reactions) the agent should emit in a single burst.
    pub max_actions_per_turn: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            persona_instructions: String::new(),
            reply_footer: None,
            max_actions_per_turn: 3,
        }
    }
}

/// Role of a participant message stored in room memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    Student,
    Assistant,
    System,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Student => "student",
            Self::Assistant => "assistant",
            Self::System => "system",
        }
    }
}

/// Quoted message context when a participant replies to a specific earlier message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedMessage {
    pub message_id: String,
    pub sender_name: String,
    pub excerpt: String,
}

/// Emoji reaction event targeting a specific message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionEvent {
    pub target_message_id: String,
    pub emoji: String,
}

/// Media attachment kind on an inbound message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    Audio,
    Document,
}

impl AttachmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Document => "document",
        }
    }
}

/// Channel-agnostic media attachment metadata (e.g. screenshot of a JAMB question).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: AttachmentKind,
    pub caption: Option<String>,
    pub summary: Option<String>,
}

/// A single message stored in a room's sliding conversation history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMessage {
    pub id: i64,
    pub room_id: String,
    pub external_message_id: Option<String>,
    pub reply_to_message_id: Option<String>,
    pub reply_to_excerpt: Option<String>,
    pub sender_name: String,
    pub role: MessageRole,
    pub content: String,
    pub created_at_epoch_ms: i64,
}

/// New message payload before persistence assigns an auto-incremented `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRoomMessage {
    pub room_id: String,
    pub external_message_id: Option<String>,
    pub reply_to_message_id: Option<String>,
    pub reply_to_excerpt: Option<String>,
    pub sender_name: String,
    pub role: MessageRole,
    pub content: String,
    pub created_at_epoch_ms: i64,
}

/// Active tutoring mode for a registered room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    #[default]
    Idle,
    Tutorial,
    Quiz,
}

impl SessionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Tutorial => "tutorial",
            Self::Quiz => "quiz",
        }
    }
}

/// Persistent session state for a registered room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSession {
    pub room_id: String,
    pub mode: SessionMode,
    pub active_topic_id: Option<String>,
    pub state_note: String,
    pub updated_at_epoch_ms: i64,
}
