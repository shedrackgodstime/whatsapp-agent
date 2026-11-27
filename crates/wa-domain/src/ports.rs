//! Ports owned by the domain.
//!
//! A port is a narrow capability the use cases need. Adapters implement ports;
//! the domain never imports an adapter. Trait objects are used at the composition
//! root so implementations can be swapped at runtime without recompilation.

use async_trait::async_trait;

use crate::config::Settings;
use crate::error::PortResult;
use crate::model::{
    AuditEvent, ChatId, GroupInfo, MessageId, Participant, Role, RuntimeEvent, SenderId, Skill,
    SkillId, Timestamp, Topic, TopicStatus,
};
use crate::observation::{
    AnswerContentKind, Approval, ApprovalFingerprint, ApprovalRef, BoundAction, EvidenceRecord,
    JobRef, LabeledEvidence, LabeledText, ModelText, OpaqueRef, QueueStatus, TopicRef,
    TraceAttempt, TraceRecord, TraceRef, TutorObservation, TypedSessionEvent, WorkingSet,
};

/// Bounded composer input. The composer writes candidate content only; action
/// kind, target, approval and persistence stay with the authority use case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionRequest {
    pub kind: AnswerContentKind,
    pub working_set: WorkingSet,
    pub evidence: Vec<LabeledEvidence>,
    pub skills: Vec<LabeledText>,
    pub settings: Settings,
}

#[async_trait]
pub trait ContentComposer: Send + Sync {
    async fn compose(&self, request: &CompositionRequest) -> PortResult<ModelText>;
}

/// Trusted raw context paired with one typed observation. It is visible only to
/// the use case and transport binding; the model never receives this struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawContext {
    pub chat: ChatId,
    pub message: MessageId,
    pub sender: SenderId,
}

/// One observed event and the trusted raw identity needed for binding and state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedEvent {
    pub observation: TutorObservation,
    /// Typed, labeled excerpts bound by the transport for this one observation.
    /// They carry the exact refs in `observation.evidence_refs` and in any
    /// control variant; no raw text or identity crosses this boundary (ADR-0039).
    pub evidence: Vec<EvidenceRecord>,
    pub raw: RawContext,
}

/// The result of executing one bound action. Raw WhatsApp ids are converted to
/// opaque refs at the transport boundary before this value crosses back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub job_ref: Option<JobRef>,
    pub wa_message_id_ref: Option<OpaqueRef>,
    pub status: QueueStatus,
}

/// Typed perception stream. Every whatsrust surface becomes a `TutorObservation`,
/// while raw identity stays in `RawContext` for binder-only use.
#[async_trait]
pub trait ObservationStream: Send + Sync {
    async fn next(&self) -> PortResult<ObservedEvent>;
}

/// The only outbound side-effect port. Implementations resolve opaque refs
/// through binder-only maps and call whatsrust; they never accept model-supplied
/// chat, message, actor or approval values.
#[async_trait]
pub trait ActionSink: Send + Sync {
    async fn execute(&self, action: &BoundAction) -> PortResult<Delivery>;
}

/// Research steps for a terminal `ResearchBound` action. Results are typed
/// evidence records with provenance, never prose to reparse.
#[async_trait]
pub trait ResearchRunner: Send + Sync {
    async fn run(&self, action: &BoundAction) -> PortResult<Vec<EvidenceRecord>>;
}

/// Compose a scheduled lesson from trusted local context. It cannot choose a
/// chat, a time or a recipient.
#[async_trait]
pub trait LessonComposer: Send + Sync {
    async fn compose(
        &self,
        topic: &Topic,
        evidence: &[EvidenceRecord],
        settings: &Settings,
    ) -> PortResult<ModelText>;
}

/// Read side of group administration.
#[async_trait]
pub trait GroupReader: Send + Sync {
    async fn info(&self, chat: &ChatId) -> PortResult<GroupInfo>;
}

/// Write side of group administration. Every method here is a candidate for an
/// approval gate in `wa-domain::policy`.
#[async_trait]
pub trait GroupMutator: Send + Sync {
    async fn revoke(&self, chat: &ChatId, message: &MessageId) -> PortResult<()>;
    async fn remove(&self, chat: &ChatId, sender: &Participant) -> PortResult<()>;
    async fn set_role(&self, chat: &ChatId, sender: &Participant, role: Role) -> PortResult<()>;
}

/// Turns a due topic into the opening message and delivers it.
///
/// The scheduler owns *when*; this port owns *what is said*. Keeping them apart
/// means the scheduler never imports a model, and the model never selects a
/// chat or a delivery time.
#[async_trait]
pub trait LessonWriter: Send + Sync {
    /// Returns `true` when a message was delivered. `false` means the topic was
    /// deliberately skipped (for example, the chat is no longer allowlisted)
    /// and the scheduler may retire it.
    async fn open_topic(&self, topic: &Topic) -> PortResult<bool>;
}

/// Append-only typed session facts, evidence, approvals and local lifecycle
/// facts. Raw chat/message ids are trusted keys only; none are model-visible.
#[async_trait]
pub trait TypedStateRepository: Send + Sync {
    async fn ping(&self) -> PortResult<()>;

    async fn is_duplicate(&self, message: &MessageId) -> PortResult<bool>;
    async fn mark_seen(&self, event: &ObservedEvent) -> PortResult<()>;

    async fn append_typed_events(
        &self,
        chat: &ChatId,
        events: &[TypedSessionEvent],
    ) -> PortResult<()>;
    async fn typed_events(&self, chat: &ChatId, limit: usize)
    -> PortResult<Vec<TypedSessionEvent>>;

    async fn append_evidence(&self, chat: &ChatId, records: &[EvidenceRecord]) -> PortResult<()>;
    async fn evidence(
        &self,
        chat: &ChatId,
        refs: &[crate::observation::EvidenceRef],
    ) -> PortResult<Vec<EvidenceRecord>>;

    async fn last_fresh_line(&self, chat: &ChatId) -> PortResult<Option<Timestamp>>;
    async fn record_fresh_line(&self, chat: &ChatId, at: Timestamp) -> PortResult<()>;

    async fn topic_by_ref(&self, topic_ref: &TopicRef) -> PortResult<Option<Topic>>;
    async fn load_topics(&self, chat: &ChatId) -> PortResult<Vec<Topic>>;
    async fn list_topics(&self, limit: usize) -> PortResult<Vec<Topic>>;
    async fn save_topic(&self, topic: &Topic) -> PortResult<()>;
    async fn list_due_topics(&self, now: Timestamp, limit: usize) -> PortResult<Vec<Topic>>;
    async fn advance_topic(
        &self,
        id: &SkillId,
        next_due: Timestamp,
        status: TopicStatus,
    ) -> PortResult<()>;

    async fn append_audit(&self, event: &AuditEvent) -> PortResult<()>;
    async fn list_audit(&self, limit: usize) -> PortResult<Vec<AuditEvent>>;

    async fn save_approval(&self, approval: &Approval) -> PortResult<()>;
    async fn approval(&self, approval_ref: &ApprovalRef) -> PortResult<Option<Approval>>;
    async fn list_approvals(&self) -> PortResult<Vec<Approval>>;
    /// Pending -> Granted only on exact fingerprint match, atomically.
    async fn consume_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>>;
    /// Pending -> Denied only on exact fingerprint match, atomically.
    async fn deny_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>>;
}

/// Append-only typed perception and trace headers (ADR-0035).
///
/// This is deliberately separate from lifecycle state, and the typed path never
/// writes raw WhatsApp identity.
#[async_trait]
pub trait ObservationStore: Send + Sync {
    /// Append one immutable observation. Repeating the same value is a no-op;
    /// changing an existing key is rejected.
    async fn append_observation(&self, observation: &TutorObservation) -> PortResult<()>;
    async fn observation(
        &self,
        trace_ref: &TraceRef,
        sequence: u64,
    ) -> PortResult<Option<TutorObservation>>;
    /// Store one trace header per correlation key. Attempts are added by later
    /// phases and never create a second trace.
    async fn append_trace(&self, trace: &TraceRecord) -> PortResult<()>;
    async fn trace(&self, trace_ref: &TraceRef) -> PortResult<Option<TraceRecord>>;
    async fn trace_for_sequence(&self, sequence: u64) -> PortResult<Option<TraceRecord>>;
    /// Append one attempt to the one trace for this correlation key. This never
    /// creates a second trace and never rewrites an earlier attempt.
    async fn append_attempt(&self, trace_ref: &TraceRef, attempt: &TraceAttempt) -> PortResult<()>;
}

/// Control-plane side of approvals. Implemented by the agent use case; the HTTP
/// adapter depends only on this port, never on the agent crate.
#[async_trait]
pub trait ApprovalPort: Send + Sync {
    async fn pending(&self) -> PortResult<Vec<Approval>>;
    async fn approve(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<()>;
    async fn deny(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<()>;
}

/// Live notifications for the control plane. Implementations must never be the
/// system of record — every published fact is also written to audit state.
pub trait EventPublisher: Send + Sync {
    fn publish(&self, event: RuntimeEvent);
}

/// Read-only secret lookup by environment-variable name. `wa-config` owns the
/// environment; no other adapter is allowed to read process variables directly.
pub trait SecretReader: Send + Sync {
    fn read(&self, name: &str) -> Option<String>;
}

/// Trusted operator instructions from local files. Called per turn so SSH edits
/// take effect without a schema change or a second watcher.
pub trait SkillSource: Send + Sync {
    fn load(&self) -> PortResult<Vec<Skill>>;
}

/// Operator-authored lesson plan. Like skills, this is trusted local context;
/// group messages cannot add, reorder, or retarget topics.
pub trait TopicSource: Send + Sync {
    fn load(&self) -> PortResult<Vec<Topic>>;
}

/// Typed config snapshot plus hot-reload notification.
#[async_trait]
pub trait ConfigProvider: Send + Sync {
    fn snapshot(&self) -> Settings;
    async fn changed(&self) -> PortResult<Settings>;
}

/// Injected clock and ID generator make time and randomness deterministic in tests.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn new_id(&self) -> String;
}
