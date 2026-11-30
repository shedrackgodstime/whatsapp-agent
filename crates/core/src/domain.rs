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
    #[serde(default, skip_serializing)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomKind {
    #[default]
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

/// Controls whether students in a registered room can trigger tutor replies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    #[default]
    Interactive,
    BroadcastOnly,
    MentionsOnly,
}

impl InteractionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::BroadcastOnly => "broadcast_only",
            Self::MentionsOnly => "mentions_only",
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
    #[serde(default)]
    pub interaction_mode: InteractionMode,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub custom_instructions: Option<String>,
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
    ChannelConfigUpdated,
    McpServersUpdated,
    SchedulesUpdated,
    ChannelAccountsUpdated,
}

/// Outcome of one attempted scheduled tutorial delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleAttempt {
    pub attempted_at_epoch_ms: i64,
    pub delivery_status: String,
    #[serde(default)]
    pub delivery_detail: Option<String>,
}

/// Stable identifier for a selected manual or catalog topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum TopicSelection {
    Catalog {
        exam_code: String,
        subject_slug: String,
        topic_slug: String,
        #[serde(default)]
        subtopic_slug: Option<String>,
    },
    Saved {
        topic_id: String,
    },
}

/// Recurring or delayed tutorial schedule bound to a registered `Room`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub room_id: String,
    pub topic_ref: String,
    pub interval_minutes: u64,
    pub next_run_epoch_ms: i64,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub max_runs: Option<u64>,
    #[serde(default)]
    pub runs_completed: u64,
    #[serde(default)]
    pub last_attempt_epoch_ms: Option<i64>,
    #[serde(default)]
    pub last_delivery_status: Option<String>,
    #[serde(default)]
    pub last_delivery_detail: Option<String>,
    #[serde(default)]
    pub attempt_history: Vec<ScheduleAttempt>,
    #[serde(default)]
    pub topic_selection: Option<TopicSelection>,
    pub enabled: bool,
}

/// Transport type for an external Model Context Protocol (MCP) server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransportKind {
    Http,
    Stdio,
}

impl McpTransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Stdio => "stdio",
        }
    }
}

/// Configured external MCP server (e.g. Exa web search, JAMB syllabus/past-questions server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub id: String,
    pub name: String,
    pub transport: McpTransportKind,
    pub url: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key_header: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub enabled: bool,
}

/// Configured messaging account instance (e.g., `"whatsapp"` or `"whatsapp-2"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelAccount {
    pub id: String,
    pub channel_type: String,
    pub label: String,
    pub session_db: String,
    pub enabled: bool,
}

/// Moderation behavior applied to configured message types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModerationMode {
    Off,
    LogOnly,
    #[default]
    Delete,
}

impl ModerationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::LogOnly => "log_only",
            Self::Delete => "delete",
        }
    }
}

/// Config-driven settings for a messaging channel (e.g. `"whatsapp"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelConfig {
    pub channel: String,
    pub enabled: bool,
    pub auto_connect: bool,
    pub debounce_ms: u64,
    /// Moderation behavior: disabled, log-only, or delete.
    #[serde(default)]
    pub moderation_mode: ModerationMode,
    /// Apply moderation to sticker messages from non-admin senders in registered rooms.
    #[serde(default)]
    pub moderation_delete_stickers: bool,
    /// Apply moderation to link messages from non-admin senders in registered rooms.
    #[serde(default)]
    pub moderation_delete_links: bool,
}

impl ChannelConfig {
    pub fn default_for(channel: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            enabled: true,
            auto_connect: false,
            debounce_ms: 1500,
            moderation_mode: ModerationMode::Delete,
            moderation_delete_stickers: true,
            moderation_delete_links: true,
        }
    }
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
    Sticker,
    Video,
}

impl AttachmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Sticker => "sticker",
            Self::Video => "video",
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
    #[serde(skip_serializing, default)]
    pub sender_id: Option<String>,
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
    #[serde(skip_serializing, default)]
    pub sender_id: Option<String>,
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
    Paused,
}

impl SessionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Tutorial => "tutorial",
            Self::Quiz => "quiz",
            Self::Paused => "paused",
        }
    }
}

/// Persistent session state for a registered room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSession {
    pub room_id: String,
    pub mode: SessionMode,
    pub active_topic_id: Option<String>,
    #[serde(default)]
    pub topic_selection: Option<TopicSelection>,
    pub state_note: String,
    #[serde(default)]
    pub started_at_epoch_ms: i64,
    pub updated_at_epoch_ms: i64,
}
