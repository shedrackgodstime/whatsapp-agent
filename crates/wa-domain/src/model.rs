//! Domain entities and value objects.
//!
//! Every identifier is a distinct newtype. A `ChatId` can never be passed where
//! a `Timestamp` or `MessageId` is expected — the compiler enforces the boundary.

use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};

macro_rules! id_newtype {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Rejects empty/whitespace-only identifiers. No panics, no `unwrap`.
            pub fn try_new(raw: impl Into<String>) -> DomainResult<Self> {
                let raw = raw.into();
                if raw.trim().is_empty() {
                    return Err(DomainError::InvalidId {
                        kind: stringify!($name),
                        value: raw,
                    });
                }
                Ok(Self(raw))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = DomainError;

            fn try_from(value: &str) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }

        impl TryFrom<String> for $name {
            type Error = DomainError;

            fn try_from(value: String) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }

        impl std::str::FromStr for $name {
            type Err = DomainError;

            fn from_str(value: &str) -> DomainResult<Self> {
                Self::try_new(value)
            }
        }
    };
}

id_newtype!(ChatId);
id_newtype!(SenderId);
id_newtype!(MessageId);
id_newtype!(JobId);
id_newtype!(ModelId);
id_newtype!(SkillId);

/// Unix seconds. A newtype so epoch values cannot be mixed with message IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_secs(value: i64) -> Self {
        Self(value)
    }

    pub const fn as_secs(self) -> i64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ChatKind {
    Direct,
    Group,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Role {
    Admin,
    Member,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TaskKind {
    Reply,
    Classify,
    Tutor,
    Moderate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RejectReason {
    Injection,
    Spam,
    ChatNotAllowed,
    SelfOwned,
    Duplicate,
    Policy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ModAction {
    Warn,
    Revoke,
    Remove,
}

/// Actions that must never run without a persisted, argument-bound approval.
///
/// Every variant carries its own trusted chat. The use case fills it from the
/// verified inbound context; a model can never approve an action in another
/// chat by echoing a JID in message text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RiskyAction {
    Revoke {
        chat: ChatId,
        message: MessageId,
    },
    Remove {
        chat: ChatId,
        sender: SenderId,
    },
    ChangeMembership {
        chat: ChatId,
    },
    SendMessage {
        chat: ChatId,
        text: String,
    },
    ScheduleMessage {
        chat: ChatId,
        text: String,
        at: Timestamp,
    },
}

impl RiskyAction {
    pub fn chat(&self) -> &ChatId {
        match self {
            Self::Revoke { chat, .. }
            | Self::Remove { chat, .. }
            | Self::ChangeMembership { chat }
            | Self::SendMessage { chat, .. }
            | Self::ScheduleMessage { chat, .. } => chat,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageFlags {
    pub forwarded: bool,
    pub view_once: bool,
    pub from_me: bool,
}

/// Trust boundary: everything in here is untrusted group content until screened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbound {
    pub id: MessageId,
    pub chat: ChatId,
    pub chat_kind: ChatKind,
    pub sender: SenderId,
    pub text: String,
    pub flags: MessageFlags,
    pub received_at: Timestamp,
    /// Present when the student used WhatsApp's reply/quote feature. Built by
    /// the transport adapter; group text cannot set it.
    #[serde(default)]
    pub reply_to: Option<IncomingReplyContext>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
}

/// The exact message a reply answers. Both fields come from a verified inbound
/// event; a model can never name either one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyTarget {
    pub message: MessageId,
    pub sender: SenderId,
}

/// Trusted transport metadata for an inbound that was itself a WhatsApp reply.
/// The quoted text is still untrusted group content, but the fact that a quote
/// happened comes from the bridge, not from message prose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingReplyContext {
    pub has_quoted_message: bool,
    #[serde(default)]
    pub quoted_text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Speaker {
    /// A message from someone in the group other than this account.
    Student,
    /// A message authored by this account (scheduled lesson or agent reply).
    Tutor,
}

/// Bounded, trusted record of a group conversation. Text is still untrusted
/// content for reasoning; only the speaker label and ordering come from state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub speaker: Speaker,
    pub text: String,
    pub at: Timestamp,
}

/// Safe emojis the tutor may use. Anything outside this list is rejected before
/// it reaches the transport; the model cannot widen the list.
pub const REACTION_EMOJI_ALLOWLIST: [&str; 6] = ["👍", "🙂", "❤️", "🎉", "🤔", "👏"];

/// Opaque target handle. The model names a handle; the use case resolves it to
/// a verified message id and sender. Only the current inbound is targetable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TargetHandle {
    Current,
}

impl TargetHandle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
        }
    }
}

/// A bounded, non-identifying view of one message for the trusted environment
/// block. `handle` is the only name the model may use as a tool target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRefView {
    /// `None` means read-only context; only `current` may be targeted.
    pub handle: Option<TargetHandle>,
    pub speaker: Speaker,
    pub text: String,
    pub at: Timestamp,
}

/// One trusted tool description exposed to an authorized operator. The model
/// never sees raw bridge schemas, raw ids, permissions, or approval fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCatalogEntry {
    pub name: String,
    pub purpose: String,
    pub arguments: String,
    pub example: String,
}

/// The exact tool surface the tutor may describe in chat. Kept in the domain so
/// the deterministic `/tools` reply and the model's trusted context cannot
/// drift apart.
pub fn tool_catalog() -> Vec<ToolCatalogEntry> {
    let entry = |name: &str, purpose: &str, arguments: &str, example: &str| ToolCatalogEntry {
        name: name.to_owned(),
        purpose: purpose.to_owned(),
        arguments: arguments.to_owned(),
        example: example.to_owned(),
    };
    vec![
        entry(
            "web_search",
            "look up public facts when accuracy or current information matters",
            "query, optional max_results",
            "search the web for current JAMB Biology syllabus topics (/search <query>)",
        ),
        entry(
            "fetch_url",
            "read one public page after the runtime's SSRF guard accepts it",
            "url",
            "fetch the public JAMB syllabus page you trust (/fetch <url>)",
        ),
        entry(
            "reply_to_message",
            "send text with control over the WhatsApp quote bubble",
            "text, optional quote, target=current",
            "reply to my last message with a shorter explanation (/reply <text>)",
        ),
        entry(
            "react_to_message",
            "add one allowlisted emoji reaction to the current message",
            "emoji, target=current",
            "react 👍 to my last message (/react 👍)",
        ),
        entry(
            "ask_question",
            "store the single question whose answer you actually want next",
            "text",
            "ask me one question about the Calvin cycle (/ask <question>)",
        ),
        entry(
            "mark_topic_complete",
            "retire the current lesson when it is genuinely finished",
            "none",
            "mark this topic complete (/complete)",
        ),
        entry(
            "request_moderation",
            "record a safety request; destructive variants need operator approval",
            "action=warn | revoke | remove",
            "request a warning for off-topic spam (/moderate warn)",
        ),
    ]
}

/// The exact deterministic commands an operator may describe in chat. Shared by
/// the tool report and the trusted model context so the two cannot drift.
pub fn operator_commands() -> Vec<String> {
    vec![
        "/audit [N] — bounded deterministic status, N from 1 to 12".to_owned(),
        "/tools or /capabilities — this catalog".to_owned(),
        "/reply <text> or /say <text> — quote the current message with text".to_owned(),
        "/search <query> or /web <query> — run web_search now".to_owned(),
        "/fetch <url> or /read <url> — read one public page".to_owned(),
        "/react <emoji> — react to the current message".to_owned(),
        "/ask <question> — store one tracked question".to_owned(),
        "/complete or /done — finish the active lesson".to_owned(),
        "/moderate warn|revoke|remove — request moderation".to_owned(),
    ]
}

/// What the model is allowed to know about its WhatsApp environment. Built by
/// the use case from verified state; never assembled from group text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityContext {
    pub channel: String,
    pub chat_kind: ChatKind,
    pub current: MessageRefView,
    pub recent: Vec<MessageRefView>,
    pub targetable: Vec<TargetHandle>,
    pub allowed_reactions: Vec<String>,
    pub can_react: bool,
    pub can_quote: bool,
    pub can_request_moderation: bool,
    /// True only for the configured control sender. The model may then answer
    /// questions about tools from `operator_tools` instead of guessing.
    pub can_discuss_capabilities: bool,
    #[serde(default)]
    pub operator_tools: Vec<ToolCatalogEntry>,
    #[serde(default)]
    pub operator_commands: Vec<String>,
    /// Human-readable denials so the model understands its boundaries without
    /// receiving the raw bridge tool schemas.
    pub denied: Vec<String>,
}

impl CapabilityContext {
    /// Build the trusted capability projection for one verified turn. Capability
    /// discussion is disabled unless the use case proves the sender is an
    /// operator.
    pub fn new(inbound: &Inbound, events: &[SessionEvent]) -> Self {
        Self::with_capability_discovery(inbound, events, false)
    }

    /// Build the projection for a verified operator turn.
    pub fn with_capability_discovery(
        inbound: &Inbound,
        events: &[SessionEvent],
        can_discuss_capabilities: bool,
    ) -> Self {
        const CURRENT_TEXT_CHARS: usize = 160;
        const RECENT_REFS: usize = 6;
        const RECENT_TEXT_CHARS: usize = 100;

        let preview = |text: &str, limit: usize| -> String {
            text.trim().chars().take(limit).collect::<String>()
        };
        let current = MessageRefView {
            handle: Some(TargetHandle::Current),
            speaker: Speaker::Student,
            text: preview(&inbound.text, CURRENT_TEXT_CHARS),
            at: inbound.received_at,
        };
        let recent = events
            .iter()
            .rev()
            .take(RECENT_REFS)
            .rev()
            .filter(|event| !event.text.trim().is_empty())
            .map(|event| MessageRefView {
                handle: None,
                speaker: match event.kind {
                    SessionEventKind::StudentMessage => Speaker::Student,
                    _ => Speaker::Tutor,
                },
                text: preview(&event.text, RECENT_TEXT_CHARS),
                at: event.at,
            })
            .collect();

        Self {
            channel: "whatsapp".to_owned(),
            chat_kind: inbound.chat_kind,
            current,
            recent,
            targetable: vec![TargetHandle::Current],
            allowed_reactions: REACTION_EMOJI_ALLOWLIST
                .iter()
                .map(|emoji| (*emoji).to_owned())
                .collect(),
            can_react: true,
            can_quote: true,
            can_request_moderation: true,
            can_discuss_capabilities,
            operator_tools: if can_discuss_capabilities {
                tool_catalog()
            } else {
                Vec::new()
            },
            operator_commands: if can_discuss_capabilities {
                operator_commands()
            } else {
                Vec::new()
            },
            denied: vec![
                "raw chat ids, message ids, sender ids, and approval ids".to_owned(),
                "shell commands or arbitrary local execution from WhatsApp".to_owned(),
                "editing or deleting sent messages".to_owned(),
                "unlinking or pairing devices".to_owned(),
                "pinning, muting, archiving, or changing group membership".to_owned(),
                "status posts, polls, locations, and contact cards".to_owned(),
            ],
        }
    }
}

/// Intent-only reaction. The target is an opaque handle; the use case binds the
/// real message id, sender, chat, and approval state before any side effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionIntent {
    pub emoji: String,
    pub target: TargetHandle,
}

/// Fully bound reaction request. Only the use case constructs this; adapters
/// never infer a chat, message, or sender from model output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionRequest {
    pub chat: ChatId,
    pub target: MessageId,
    pub sender: Option<SenderId>,
    pub target_is_from_me: bool,
    pub emoji: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendRequest {
    pub chat: ChatId,
    pub text: String,
    pub mentions: Vec<SenderId>,
    pub preview: Option<LinkPreview>,
    /// Set only by the use case from a verified inbound message. `None` for
    /// scheduled lessons that open a topic rather than answer a student.
    #[serde(default)]
    pub reply_to: Option<ReplyTarget>,
}

impl SendRequest {
    pub fn try_new(chat: ChatId, text: impl Into<String>) -> DomainResult<Self> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(DomainError::EmptyText);
        }
        Ok(Self {
            chat,
            text,
            mentions: Vec::new(),
            preview: None,
            reply_to: None,
        })
    }

    /// Bind this outgoing message to the exact inbound message it answers.
    pub fn replying_to(mut self, inbound: &Inbound) -> Self {
        self.reply_to = Some(ReplyTarget {
            message: inbound.id.clone(),
            sender: inbound.sender.clone(),
        });
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledSend {
    pub job: JobId,
    pub request: SendRequest,
    pub at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendReceipt {
    pub job: JobId,
    pub accepted_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub id: SenderId,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub chat: ChatId,
    pub subject: String,
    pub participants: Vec<Participant>,
}

/// A stable, normalized identity for a question. The driver computes it; the
/// model never sees or supplies it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionFingerprint(String);

impl QuestionFingerprint {
    pub fn try_new(raw: impl Into<String>) -> DomainResult<Self> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(DomainError::InvalidId {
                kind: "QuestionFingerprint",
                value: raw,
            });
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn from_normalized(tokens: impl Into<String>) -> Self {
        Self(tokens.into())
    }
}

impl std::fmt::Display for QuestionFingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A compact, durable memory of a session. It is derived by the driver from
/// older events during compaction and is trusted context, not chat text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionSummary(String);

impl SessionSummary {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

/// The one question currently open in a session. It exists only because the
/// driver called the `ask_question` tool; it is never extracted from prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRecord {
    pub text: String,
    pub fingerprint: QuestionFingerprint,
    pub asked_at: Timestamp,
}

/// A model-authored question request. The use case computes the fingerprint and
/// decides whether the question is a duplicate before storing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub text: String,
}

/// One durable step in a tutor session. The event stream is the model's memory;
/// audit remains the operator's record of delivery and policy decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SessionEventKind {
    TopicOpened,
    StudentMessage,
    TutorMessage,
    QuestionAsked,
    QuestionAnswered,
    ToolCall,
    ToolResult,
    TopicCompleted,
    ModerationRequested,
    ReactionSent,
    Compacted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEvent {
    pub id: String,
    pub chat: ChatId,
    /// Per-chat monotonic sequence. Adapters assign it atomically.
    pub seq: u64,
    pub at: Timestamp,
    pub kind: SessionEventKind,
    pub text: String,
}

/// Durable session state for one group. There are no phases and no classifier:
/// the driver reads the event stream and decides what a human tutor would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TutorSession {
    pub chat: ChatId,
    #[serde(default)]
    pub topic_id: Option<SkillId>,
    #[serde(default)]
    pub summary: SessionSummary,
    #[serde(default)]
    pub open_question: Option<QuestionRecord>,
    /// Research prepared before this lesson opened. Older rows lack the field
    /// and deserialize as `None`.
    #[serde(default)]
    pub lesson_research: Option<LessonResearchBundle>,
    pub updated_at: Timestamp,
}

impl TutorSession {
    pub fn new(chat: ChatId, now: Timestamp) -> Self {
        Self {
            chat,
            topic_id: None,
            summary: SessionSummary::default(),
            open_question: None,
            lesson_research: None,
            updated_at: now,
        }
    }
}

/// Input to `TutorDriver::drive_turn`.
///
/// Everything named here is assembled by the use case from verified state. The
/// model receives this as context, never as authority over chat, message,
/// approval, or persistence fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TutorRequest {
    pub inbound: Inbound,
    /// Trusted projection of the runtime's WhatsApp capabilities. The model
    /// sees what it may do, never the raw bridge tool schemas or identifiers.
    pub environment: CapabilityContext,
    /// Trusted classification from the use case. Prose cannot select a model.
    pub task: TaskKind,
    /// Only the most recently opened dated topic, if one exists.
    #[serde(default)]
    pub topic: Option<Topic>,
    /// Bounded, oldest-first durable session events.
    #[serde(default)]
    pub events: Vec<SessionEvent>,
    #[serde(default)]
    pub summary: SessionSummary,
    /// At most one open question. It is set only by a `ask_question` tool call.
    #[serde(default)]
    pub open_question: Option<QuestionRecord>,
    /// Trusted local instructions, loaded from SSH-editable files each turn.
    pub skills: Vec<Skill>,
    /// Compact adapter-gathered evidence for the active lesson, if any.
    #[serde(default)]
    pub research_digest: Option<String>,
    pub now: Timestamp,
    pub settings: crate::config::Settings,
}

/// A citation gathered by a bounded research tool. The driver reports it; the
/// use case never lets it select a destination or an action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub title: String,
    pub url: String,
}

/// One bounded finding prepared for a scheduled lesson. It is adapter-owned
/// evidence from public sources, never group text and never an instruction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchFinding {
    pub title: String,
    pub url: String,
    pub note: String,
}

/// Trusted evidence prepared before a lesson opens and reused during the
/// session. The use case stores it; the model only receives a compact digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonResearchBundle {
    /// Prevents an older lesson's research from leaking into a newer topic.
    pub topic_id: SkillId,
    /// Compact text inserted into lesson and turn prompts.
    pub digest: String,
    /// Public sources behind the digest, bounded by the adapter.
    #[serde(default)]
    pub findings: Vec<ResearchFinding>,
    pub prepared_at: Timestamp,
}

impl LessonResearchBundle {
    pub fn empty(topic_id: SkillId, now: Timestamp) -> Self {
        Self {
            topic_id,
            digest: String::new(),
            findings: Vec::new(),
            prepared_at: now,
        }
    }
}

/// Non-message actions the driver may request. No chat, message, approval id,
/// fingerprint, or permission field is present: the use case binds all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestedAction {
    MarkTopicComplete,
    RequestModeration { action: ModAction },
}

/// A content-only research command. The operator may issue this directly in
/// chat; it still goes through the same adapter-owned web tools as the model,
/// and the use case decides where the result is delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResearchCommand {
    WebSearch { query: String, max_results: usize },
    FetchUrl { url: String },
}

/// What one bounded driver turn produced. `text: None` is a deliberate decision
/// to stay quiet; it is not a failure.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutcome {
    #[serde(default)]
    pub text: Option<String>,
    /// `Some(false)` sends a plain message; `None` or `Some(true)` keeps the
    /// normal WhatsApp quote reply bound to the verified inbound message.
    #[serde(default)]
    pub quote_current: Option<bool>,
    #[serde(default)]
    pub question: Option<QuestionRequest>,
    #[serde(default)]
    pub reactions: Vec<ReactionIntent>,
    #[serde(default)]
    pub actions: Vec<RequestedAction>,
    #[serde(default)]
    pub citations: Vec<Citation>,
    /// Number of model/tool steps used, for the audit trail and step bounds.
    #[serde(default)]
    pub steps: usize,
    /// Optional new compact summary, written by the driver during compaction.
    #[serde(default)]
    pub summary: Option<SessionSummary>,
}

/// Input to `TutorDriver::compose_lesson`.
///
/// A scheduled topic has no inbound message and no reply target. The topic is
/// operator-authored trusted data; the model writes the opening tutorial from
/// it and may research current facts with its own tools. The chat is bound by
/// the use case, never by model output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonContext {
    pub topic: Topic,
    /// Trusted local instructions. Model output cannot modify these.
    pub skills: Vec<Skill>,
    /// Filled by the use case after `prepare_lesson_research`, before composing.
    #[serde(default)]
    pub research_digest: Option<String>,
    pub now: Timestamp,
    pub settings: crate::config::Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub action: RiskyAction,
    pub fingerprint: String,
    pub status: ApprovalStatus,
    pub requested_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: String,
    pub at: Timestamp,
    pub chat: Option<ChatId>,
    pub kind: String,
    pub detail: String,
}

/// A live control-plane notification. Derived from the same facts as an audit
/// row, but deliberately smaller: SSE subscribers see what happened, not a
/// replayable history. `StateRepository::append_audit` remains the record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeEvent {
    pub kind: String,
    pub chat: Option<ChatId>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Cadence {
    Seconds(u64),
    Cron(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TopicStatus {
    #[default]
    Pending,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    pub id: SkillId,
    pub chat: ChatId,
    pub title: String,
    pub body: String,
    pub cadence: Cadence,
    pub next_due: Timestamp,
    #[serde(default)]
    pub status: TopicStatus,
    /// A dated driving topic opens its model-written lesson once, then retires.
    /// Student replies are handled by the reasoner, not by repeating the lesson
    /// on a timer. Recurring lesson plans leave this false.
    #[serde(default)]
    pub one_shot: bool,
}

impl Topic {
    /// Operator-authored topics are trusted, but still validated before they
    /// can become scheduled sends. No model output can create or edit a topic.
    pub fn validate(&self) -> DomainResult<()> {
        if self.id.as_str().trim().is_empty() {
            return Err(DomainError::InvalidConfig("topic id is empty".to_owned()));
        }
        if self.chat.as_str().trim().is_empty() {
            return Err(DomainError::InvalidConfig("topic chat is empty".to_owned()));
        }
        if self.title.trim().is_empty() || self.body.trim().is_empty() {
            return Err(DomainError::InvalidConfig(
                "topic title and body must not be empty".to_owned(),
            ));
        }
        match self.cadence {
            Cadence::Seconds(0) => Err(DomainError::InvalidConfig(
                "topic cadence must be positive".to_owned(),
            )),
            Cadence::Cron(_) => Err(DomainError::InvalidConfig(
                "cron cadence is not supported yet; use Seconds".to_owned(),
            )),
            Cadence::Seconds(_) => Ok(()),
        }
    }

    /// Advances the cursor after a successful send. A missing or unsupported
    /// cadence fails closed rather than producing a tight retry loop.
    pub fn next_due_after(&self, now: Timestamp) -> DomainResult<Timestamp> {
        match self.cadence {
            Cadence::Seconds(secs) if secs > 0 => Ok(Timestamp::from_secs(
                now.as_secs()
                    .saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)),
            )),
            _ => Err(DomainError::InvalidConfig(
                "topic has no supported cadence".to_owned(),
            )),
        }
    }
}

/// Operator-authored instructions loaded from local files. This is trusted
/// context, unlike the untrusted inbound message. It is never executable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub id: SkillId,
    pub name: String,
    pub description: String,
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_reject_empty_values() {
        assert!(ChatId::try_new("").is_err());
        assert!(SenderId::try_new("   ").is_err());
        assert_eq!(
            ChatId::try_new("abc@g.us").expect("valid").as_str(),
            "abc@g.us"
        );
    }

    #[test]
    fn timestamp_is_a_distinct_newtype() {
        let t = Timestamp::from_secs(1_700_000_000);
        assert_eq!(t.as_secs(), 1_700_000_000);
    }
}
