//! Typed observations — the one perception boundary (ADR-0033).
//!
//! This module is pure data. It preserves what the transport actually observed
//! and labels every model-visible value. It contains no raw WhatsApp identity:
//! chats, messages, actors and evidence are opaque refs whose raw forms live only
//! in the transport/binder store.

use serde::{Deserialize, Serialize};

use crate::model::{ChatKind, SkillId, Timestamp};

pub mod action;
pub mod authority;
pub mod capability;
pub mod control;
pub mod discourse;
pub mod memory;
pub mod referent;
pub mod trace;
pub mod validation;

pub use action::{AnswerContentKind, ResearchPurpose, SilenceReason, TutorAction, Verdict};
pub use memory::{EvidenceRecord, ToolKind, TypedSessionEvent, WorkingSet};
pub use trace::TraceAttempt;
pub use validation::{
    Approval, ApprovalFingerprint, ApprovalPolicy, ApprovalState, ApprovalStatus, BoundAction,
    StateMutation, ValidationContext, ValidationDenyReason, ValidationResult,
};

/// Confidence is always an explicit 0..=100 value, never a float.
pub type Confidence = u8;

macro_rules! opaque_ref {
    ($name:ident, $prefix:literal) => {
        #[doc = concat!("Opaque ", $prefix, " reference. The raw value stays in the binder-only store.")]
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Build an opaque ref from a namespace generation and a local ordinal.
            /// Neither argument is a raw WhatsApp identifier.
            pub fn new(generation: u64, ordinal: u64) -> Self {
                Self(format!(concat!($prefix, ":g{}:{}"), generation, ordinal))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn namespace(&self) -> &'static str {
                $prefix
            }

            /// Process generation stamped into this ref. It is a local namespace,
            /// never a WhatsApp identity.
            pub fn generation(&self) -> u64 {
                self.0
                    .split(':')
                    .nth(1)
                    .and_then(|part| part.strip_prefix('g'))
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0)
            }

            /// Derive a durable key from a digest. Used for content-addressed
            /// refs where no raw id exists (quoted text, tool registries).
            pub fn from_digest(generation: u64, digest: &[u8]) -> Self {
                let mut key = [0u8; 8];
                let take = digest.len().min(key.len());
                key[..take].copy_from_slice(&digest[..take]);
                let ordinal = u64::from_le_bytes(key);
                Self(format!(concat!($prefix, ":g{}:{}"), generation, ordinal))
            }
        }
    };
}

opaque_ref!(OpaqueChatRef, "chat");
opaque_ref!(OpaqueMessageRef, "msg");
opaque_ref!(OpaqueActorRef, "actor");
opaque_ref!(EvidenceRef, "evidence");
opaque_ref!(TopicRef, "topic");
opaque_ref!(QuestionRef, "question");
opaque_ref!(ActionRef, "action");
opaque_ref!(ApprovalRef, "approval");
opaque_ref!(ModerationRef, "moderation");
opaque_ref!(TraceRef, "trace");
opaque_ref!(JobRef, "job");

/// Deterministic opaque ref for a trusted raw chat key. The raw value stays in
/// the binder/state; only this digest-derived ref crosses a model boundary.
pub fn chat_ref_for(generation: u64, raw: &str) -> OpaqueChatRef {
    OpaqueChatRef::from_digest(generation, raw.as_bytes())
}

/// Deterministic opaque ref for an operator-authored topic id. The raw skill id
/// stays in trusted state; only this content-addressed ref is model-visible.
pub fn topic_ref_for(id: &SkillId) -> TopicRef {
    TopicRef::from_digest(0, id.as_str().as_bytes())
}

/// One ref type for every model-visible reference. Raw identities never appear
/// in this union.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "ref", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OpaqueRef {
    Chat(OpaqueChatRef),
    Message(OpaqueMessageRef),
    Actor(OpaqueActorRef),
    Evidence(EvidenceRef),
    Topic(TopicRef),
    Question(QuestionRef),
    Action(ActionRef),
    Approval(ApprovalRef),
    Moderation(ModerationRef),
    Trace(TraceRef),
    Job(JobRef),
}

/// Canonical trust taxonomy from contract 08 §2. One enum, used everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TrustLabel {
    ControlCommand,
    OperatorTrusted,
    SyllabusAuthority,
    KeyedItem,
    OperatorSeed,
    ToolEvidence,
    QuotedGroupText,
    DirectGroupText,
    ForwardedText,
    SelfMessage,
    Receipt,
    Presence,
    DerivedProjection,
}

/// Every model-visible text value carries its own trust label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabeledText {
    pub value: String,
    pub trust: TrustLabel,
    pub source_ref: OpaqueRef,
}

impl LabeledText {
    pub fn new(value: impl Into<String>, trust: TrustLabel, source_ref: OpaqueRef) -> Self {
        Self {
            value: value.into(),
            trust,
            source_ref,
        }
    }
}

/// Model-authored candidate content. Model-written does not mean trusted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelText {
    pub value: String,
    pub trust: TrustLabel,
}

impl ModelText {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            trust: TrustLabel::DerivedProjection,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActorClass {
    /// The bot's own prior message: continuity, never a new instruction.
    /// Serialized as `self`; the Rust identifier cannot be the keyword `Self`.
    #[serde(rename = "self")]
    Own,
    VerifiedOperator,
    KnownStudent,
    Unknown,
}

/// Normalized identity form only. No raw JID ever appears here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SenderForm {
    Pn,
    Lid,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageFlagsView {
    pub is_forwarded: bool,
    pub forwarding_score: u8,
    pub is_view_once: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SourceKind {
    Syllabus,
    Brochure,
    OfficialAnnouncement,
    AnswerKey,
    OperatorSeed,
    WebSearch,
    FetchedPage,
    GroupMessage,
    SelfMessage,
    ToolCall,
    Scheduler,
    AdminApi,
    ControlParser,
    PresenceChannel,
    OutboundQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuthorityLevel {
    Authoritative,
    VerifiedKey,
    CuratedSeed,
    UntrustedEvidence,
    Derived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MediaKindView {
    Image,
    Audio,
    VoiceNote,
    Video,
    Gif,
    Document,
    Sticker,
    UnknownMedia,
}

/// Coarse content class for a quoted message. Never the raw encoded payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ContentKindView {
    Text,
    Caption,
    Image,
    Audio,
    VoiceNote,
    Video,
    Gif,
    Document,
    Sticker,
    Location,
    Contact,
    Reaction,
    Edit,
    Revoke,
    Poll,
    DeliveryReceipt,
    Presence,
    OutboundStatus,
    Control,
    Unknown,
}

/// The closed action space from contract 08 §5. Actions carry no chat, raw id,
/// permission, fingerprint or executable payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActionKind {
    Reply,
    React,
    AskQuestion,
    CompleteTopic,
    ModerateWarn,
    ModerateRevoke,
    ModerateRemove,
    Research,
    SendText,
    Answer,
    Clarify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ModerationAction {
    Warn,
    Revoke,
    Remove,
}

impl ModerationAction {
    pub fn action_kind(self) -> ActionKind {
        match self {
            Self::Warn => ActionKind::ModerateWarn,
            Self::Revoke => ActionKind::ModerateRevoke,
            Self::Remove => ActionKind::ModerateRemove,
        }
    }
}

/// Exact authorized slash-command semantics. Arguments are evidence refs, never
/// raw chat text, ids, or targets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ControlKind {
    Audit { limit: Option<u8> },
    Tools,
    Reply { text_ref: EvidenceRef },
    Search { query_ref: EvidenceRef },
    Fetch { url_ref: EvidenceRef },
    React { emoji: Emoji },
    Ask { question_ref: EvidenceRef },
    Complete,
    Moderate { action: ModerationAction },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeliveryStatus {
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
    UnknownStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum QueueStatus {
    Queued,
    Sending,
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PresenceState {
    Composing,
    Recording,
    Paused,
    Online,
    Offline,
}

/// An allowlisted reaction value. The transport parses this from labeled text;
/// the model cannot widen the set.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Emoji(String);

impl Emoji {
    pub fn try_new(value: impl Into<String>, allowlist: &[String]) -> Option<Self> {
        let value = value.into();
        allowlist
            .iter()
            .any(|allowed| allowed == &value)
            .then_some(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreviewView {
    pub url: LabeledText,
    pub title: Option<LabeledText>,
    pub description: Option<LabeledText>,
}

/// Metadata only. Byte payloads, vcards and precise coordinates never appear.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadataView {
    pub mime: Option<String>,
    pub filename: Option<LabeledText>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub page_count: Option<u32>,
    pub has_bytes: bool,
}

/// Where an observation came from. Presence and outbound status are separate
/// surfaces on the embedded bridge, not conversational input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SourceSurface {
    #[serde(rename = "whatsapp_inbound")]
    WhatsAppInbound,
    PresenceChannel,
    OutboundStatus,
    Scheduler,
    AdminApi,
    ControlParser,
}

/// Typed content payload. No variant carries raw bytes, raw ids or raw jids.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ContentKind {
    Text {
        body: LabeledText,
        link_preview: Option<LinkPreviewView>,
    },
    Caption {
        media_kind: MediaKindView,
        caption: LabeledText,
        metadata: MediaMetadataView,
    },
    MediaOnly {
        media_kind: MediaKindView,
        metadata: MediaMetadataView,
    },
    ReactionAdded {
        target_ref: OpaqueMessageRef,
        target_actor_ref: OpaqueActorRef,
        emoji: Emoji,
    },
    ReactionRemoved {
        target_ref: OpaqueMessageRef,
        target_actor_ref: OpaqueActorRef,
    },
    Edit {
        target_ref: OpaqueMessageRef,
        new_text: LabeledText,
    },
    Revoke {
        target_ref: OpaqueMessageRef,
    },
    PollCreated {
        question: LabeledText,
        options: Vec<LabeledText>,
        selectable_count: u8,
    },
    PollVote {
        poll_ref: OpaqueMessageRef,
        selected_options: Vec<u8>,
    },
    LocationView {
        name: Option<LabeledText>,
        address: Option<LabeledText>,
        has_coordinates: bool,
    },
    ContactView {
        display_name: LabeledText,
        additional_count: u8,
    },
    DeliveryReceipt {
        status: DeliveryStatus,
        job_ref: Option<JobRef>,
    },
    Presence {
        state: PresenceState,
    },
    OutboundStatus {
        job_ref: JobRef,
        status: QueueStatus,
    },
    Control {
        command_ref: OpaqueMessageRef,
        command_kind: ControlKind,
    },
    Unknown {
        reason: LabeledText,
    },
}

impl ContentKind {
    pub fn view(&self) -> ContentKindView {
        match self {
            Self::Text { .. } => ContentKindView::Text,
            Self::Caption { .. } => ContentKindView::Caption,
            Self::MediaOnly { media_kind, .. } => match media_kind {
                MediaKindView::Image => ContentKindView::Image,
                MediaKindView::Audio => ContentKindView::Audio,
                MediaKindView::VoiceNote => ContentKindView::VoiceNote,
                MediaKindView::Video => ContentKindView::Video,
                MediaKindView::Gif => ContentKindView::Gif,
                MediaKindView::Document => ContentKindView::Document,
                MediaKindView::Sticker => ContentKindView::Sticker,
                MediaKindView::UnknownMedia => ContentKindView::Unknown,
            },
            Self::ReactionAdded { .. } => ContentKindView::Reaction,
            Self::ReactionRemoved { .. } => ContentKindView::Reaction,
            Self::Edit { .. } => ContentKindView::Edit,
            Self::Revoke { .. } => ContentKindView::Revoke,
            Self::PollCreated { .. } | Self::PollVote { .. } => ContentKindView::Poll,
            Self::LocationView { .. } => ContentKindView::Location,
            Self::ContactView { .. } => ContentKindView::Contact,
            Self::DeliveryReceipt { .. } => ContentKindView::DeliveryReceipt,
            Self::Presence { .. } => ContentKindView::Presence,
            Self::OutboundStatus { .. } => ContentKindView::OutboundStatus,
            Self::Control { .. } => ContentKindView::Control,
            Self::Unknown { .. } => ContentKindView::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReferentResolutionStatus {
    Resolved,
    Partial,
    Unresolvable,
}

/// Closed set of typed reasons a referent can be partial or unresolvable.
/// Keeping these typed avoids free-form explanation strings becoming model state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReferentFailureReason {
    QuotedTextOnly,
    TruncatedOrRawJson,
    MissingMediaContext,
    MissingQuoteText,
    NoTypedLogEntry,
    UnmatchedQuote,
}

/// Deterministic referent result. A quoted target never yields to topic scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReferentResolution {
    Resolved {
        to_ref: OpaqueRef,
        trust: TrustLabel,
        excerpt_ref: EvidenceRef,
        confidence: Confidence,
    },
    Partial {
        to_ref: Option<OpaqueRef>,
        visible_excerpt_ref: EvidenceRef,
        reason: ReferentFailureReason,
        confidence: Confidence,
    },
    Unresolvable {
        visible_excerpt_ref: EvidenceRef,
        reason: ReferentFailureReason,
    },
}

impl ReferentResolution {
    pub fn status(&self) -> ReferentResolutionStatus {
        match self {
            Self::Resolved { .. } => ReferentResolutionStatus::Resolved,
            Self::Partial { .. } => ReferentResolutionStatus::Partial,
            Self::Unresolvable { .. } => ReferentResolutionStatus::Unresolvable,
        }
    }
}

/// The current WhatsApp reply metadata, resolved to an opaque ref.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedReference {
    pub message_ref: OpaqueMessageRef,
    pub content_kind: ContentKindView,
    pub text: Option<LabeledText>,
    pub sender_ref: OpaqueActorRef,
    pub sequence_hint: Option<u64>,
    pub resolution: ReferentResolution,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PresencePingKind {
    BareQuestionMark,
    ShortPresenceQuery,
}

/// Typed perception of a bounded discourse signal. Not a prompt wordlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DiscourseSignal {
    PresencePing {
        #[serde(rename = "ping_kind")]
        ping_kind: PresencePingKind,
        confidence: Confidence,
    },
    CapabilityProbe {
        confidence: Confidence,
    },
    ReferentialQuestion {
        confidence: Confidence,
    },
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub source_kind: SourceKind,
    pub fetched_at: Timestamp,
    pub topic_ref: Option<TopicRef>,
    pub authority: AuthorityLevel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabeledEvidence {
    pub excerpt: LabeledText,
    pub provenance: Provenance,
    pub confidence: Confidence,
}

/// Capability facts from the typed registry — enforced in code, not prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityView {
    pub can_reply: bool,
    pub can_react: bool,
    pub allowed_emojis: Vec<Emoji>,
    pub can_research: bool,
    pub can_ask_question: bool,
    pub can_complete_topic: bool,
    pub can_request_moderation: bool,
    pub approval_required: Vec<ActionKind>,
    pub proof_refs: Vec<EvidenceRef>,
    pub source_ref: EvidenceRef,
    /// `settings.schema_version:tool_registry_revision` from the typed registry.
    pub version: String,
}

/// One observation. Raw identity is nowhere in this struct.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TutorObservation {
    pub sequence: u64,
    pub observed_at: Timestamp,
    pub source_surface: SourceSurface,
    pub chat_ref: OpaqueChatRef,
    pub chat_kind: ChatKind,
    pub actor: ActorClass,
    pub actor_ref: OpaqueActorRef,
    pub sender_form: SenderForm,
    pub push_name: Option<LabeledText>,
    pub is_from_me: bool,
    pub content: ContentKind,
    pub quoted: Option<QuotedReference>,
    pub mentions: Vec<OpaqueActorRef>,
    pub flags: MessageFlagsView,
    pub ephemeral_expiration: Option<u32>,
    pub capability: CapabilityView,
    pub discourse: Option<DiscourseSignal>,
    pub evidence_refs: Vec<EvidenceRef>,
    pub trace_ref: TraceRef,
}

impl TutorObservation {
    /// The current message as an opaque ref. It is derived from the process
    /// generation embedded in the trace ref plus the real bridge sequence, so no
    /// raw message id is needed in the observation schema.
    pub fn message_ref(&self) -> OpaqueMessageRef {
        let generation = self
            .trace_ref
            .as_str()
            .split(':')
            .find_map(|part| part.strip_prefix('g').and_then(|value| value.parse().ok()))
            .unwrap_or(0);
        OpaqueMessageRef::new(generation, self.sequence)
    }
}

/// Correlation key for one real inbound sequence or a synthetic lifecycle event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CorrelationKey {
    InboundSequence {
        generation: u64,
        sequence: u64,
    },
    Synthetic {
        source: SourceSurface,
        local_id: String,
        occurred_at: Timestamp,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TraceMode {
    Shadow,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TraceOutcome {
    Sent,
    Silent,
    Denied,
    Failed,
    PendingApproval,
    Superseded,
}

/// Trace header. Attempt rows record the authority, validation, approval and
/// binding decisions for this observation. One trace is kept per correlation
/// key, and no raw identity is stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceRecord {
    pub trace_ref: TraceRef,
    pub correlation_key: CorrelationKey,
    pub source_surface: SourceSurface,
    pub mode: TraceMode,
    pub outcome: TraceOutcome,
    pub created_at: Timestamp,
    #[serde(default)]
    pub attempts: Vec<TraceAttempt>,
}

impl TraceRecord {
    /// Derive the single trace header for an observation. Inbound messages
    /// correlate on their real bridge sequence; lifecycle events use a typed
    /// synthetic namespace, never a WhatsApp id.
    pub fn from_observation(
        observation: &TutorObservation,
        mode: TraceMode,
        outcome: TraceOutcome,
    ) -> Self {
        let correlation_key = if observation.source_surface == SourceSurface::WhatsAppInbound {
            CorrelationKey::InboundSequence {
                generation: observation.trace_ref.generation(),
                sequence: observation.sequence,
            }
        } else {
            CorrelationKey::Synthetic {
                source: observation.source_surface,
                local_id: format!(
                    "{}:{}",
                    synthetic_namespace(observation.source_surface),
                    observation.sequence
                ),
                occurred_at: observation.observed_at,
            }
        };
        Self {
            trace_ref: observation.trace_ref.clone(),
            correlation_key,
            source_surface: observation.source_surface,
            mode,
            outcome,
            created_at: observation.observed_at,
            attempts: Vec::new(),
        }
    }

    /// Numeric part of the correlation key used by the trace sequence index.
    /// Synthetic namespaces created by lifecycle events end in a decimal
    /// sequence; other local-id shapes must provide their own lookup.
    pub fn sequence_for_lookup(&self) -> u64 {
        match &self.correlation_key {
            CorrelationKey::InboundSequence { sequence, .. } => *sequence,
            CorrelationKey::Synthetic { local_id, .. } => local_id
                .rsplit(':')
                .next()
                .and_then(|suffix| suffix.parse().ok())
                .unwrap_or(u64::MAX),
        }
    }
}

fn synthetic_namespace(source: SourceSurface) -> &'static str {
    match source {
        SourceSurface::PresenceChannel => "presence",
        SourceSurface::OutboundStatus => "outbound",
        SourceSurface::Scheduler => "scheduler",
        SourceSurface::AdminApi => "admin",
        SourceSurface::ControlParser => "control",
        _ => "synthetic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_refs_are_not_raw_ids() {
        let chat = OpaqueChatRef::new(7, 42);
        assert_eq!(chat.as_str(), "chat:g7:42");
        assert_eq!(chat.namespace(), "chat");
        let message = OpaqueMessageRef::new(7, 99);
        assert!(message.as_str().starts_with("msg:"));
    }

    #[test]
    fn labeled_text_carries_trust_and_source() {
        let text = LabeledText::new(
            "hello",
            TrustLabel::DirectGroupText,
            OpaqueRef::Message(OpaqueMessageRef::new(1, 1)),
        );
        assert_eq!(text.trust, TrustLabel::DirectGroupText);
        assert_eq!(text.value, "hello");
    }

    #[test]
    fn emoji_requires_allowlist() {
        let allow = vec!["👍".to_owned()];
        assert_eq!(Emoji::try_new("👍", &allow), Some(Emoji("👍".to_owned())));
        assert_eq!(Emoji::try_new("🚀", &allow), None);
    }

    #[test]
    fn trace_headers_use_real_or_synthetic_correlation() {
        let inbound = sample_observation(SourceSurface::WhatsAppInbound, 42);
        let trace =
            TraceRecord::from_observation(&inbound, TraceMode::Shadow, TraceOutcome::Silent);
        assert_eq!(
            trace.correlation_key,
            CorrelationKey::InboundSequence {
                generation: inbound.trace_ref.generation(),
                sequence: 42,
            }
        );
        assert_eq!(trace.trace_ref, inbound.trace_ref);
        assert_eq!(trace.mode, TraceMode::Shadow);

        let presence = sample_observation(SourceSurface::PresenceChannel, 9);
        let trace = TraceRecord::from_observation(&presence, TraceMode::Live, TraceOutcome::Silent);
        match trace.correlation_key {
            CorrelationKey::Synthetic {
                source,
                local_id,
                occurred_at,
            } => {
                assert_eq!(source, SourceSurface::PresenceChannel);
                assert_eq!(local_id, "presence:9");
                assert_eq!(occurred_at, presence.observed_at);
            }
            other => panic!("expected a synthetic correlation, got {other:?}"),
        }
    }

    fn sample_observation(source: SourceSurface, sequence: u64) -> TutorObservation {
        TutorObservation {
            sequence,
            observed_at: Timestamp::from_secs(1_700_000_000),
            source_surface: source,
            chat_ref: OpaqueChatRef::new(1, 1),
            chat_kind: crate::model::ChatKind::Group,
            actor: ActorClass::KnownStudent,
            actor_ref: OpaqueActorRef::new(1, 2),
            sender_form: SenderForm::Pn,
            push_name: None,
            is_from_me: false,
            content: ContentKind::Text {
                body: LabeledText::new(
                    "sample",
                    TrustLabel::DirectGroupText,
                    OpaqueRef::Message(OpaqueMessageRef::new(1, 3)),
                ),
                link_preview: None,
            },
            quoted: None,
            mentions: Vec::new(),
            flags: MessageFlagsView::default(),
            ephemeral_expiration: None,
            capability: CapabilityView {
                can_reply: true,
                can_react: false,
                allowed_emojis: Vec::new(),
                can_research: false,
                can_ask_question: false,
                can_complete_topic: false,
                can_request_moderation: false,
                approval_required: Vec::new(),
                proof_refs: Vec::new(),
                source_ref: EvidenceRef::new(1, 4),
                version: "5:test".to_owned(),
            },
            discourse: None,
            evidence_refs: Vec::new(),
            trace_ref: TraceRef::new(1, sequence),
        }
    }

    #[test]
    fn content_view_is_coarse() {
        let content = ContentKind::Caption {
            media_kind: MediaKindView::Document,
            caption: LabeledText::new(
                "caption",
                TrustLabel::DirectGroupText,
                OpaqueRef::Message(OpaqueMessageRef::new(1, 2)),
            ),
            metadata: MediaMetadataView {
                mime: Some("application/pdf".to_owned()),
                filename: None,
                width: None,
                height: None,
                duration_secs: None,
                page_count: Some(3),
                has_bytes: true,
            },
        };
        assert_eq!(content.view(), ContentKindView::Caption);
    }
}
