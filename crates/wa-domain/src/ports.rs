//! Ports owned by the domain.
//!
//! A port is a narrow capability the use cases need. Adapters implement ports;
//! the domain never imports an adapter. Trait objects are used at the composition
//! root so implementations can be swapped at runtime without recompilation.

use async_trait::async_trait;

use crate::config::Settings;
use crate::error::PortResult;
use crate::model::{
    ApprovalRequest, AuditEvent, ChatId, ConversationTurn, GroupInfo, Inbound, LessonContext,
    LessonResearchBundle, MessageId, Participant, ReactionRequest, ResearchCommand, Role,
    RuntimeEvent, ScheduledSend, SendReceipt, SendRequest, SessionEvent, SessionSummary, Skill,
    SkillId, Timestamp, Topic, TopicStatus, TurnOutcome, TutorRequest, TutorSession,
};
use crate::observation::{TraceRecord, TraceRef, TutorObservation};

/// Inbound events from a chat transport.
#[async_trait]
pub trait InboundStream: Send + Sync {
    async fn next(&self) -> PortResult<Option<Inbound>>;
}

/// Outbound text delivery.
#[async_trait]
pub trait MessageSink: Send + Sync {
    async fn send(&self, request: &SendRequest) -> PortResult<SendReceipt>;
}

/// Low-risk emoji reactions. Destructive bridge actions stay behind
/// `GroupMutator` and the approval gates; this port only reacts to a message
/// already bound by the use case.
#[async_trait]
pub trait ReactionSink: Send + Sync {
    async fn react(&self, request: &ReactionRequest) -> PortResult<()>;
}

/// Durable/scheduled delivery. The WhatsApp bridge can implement this directly;
/// a cron adapter can wrap it later without changing the agent.
#[async_trait]
pub trait ScheduleSink: Send + Sync {
    async fn send_at(&self, request: &SendRequest, at: Timestamp) -> PortResult<ScheduledSend>;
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

/// The model boundary. A driver owns one bounded turn: it reads the durable
/// session context, calls typed tools, and returns intent only. It knows nothing
/// about rig, HTTP, chat destinations, approval ids, or message ids.
#[async_trait]
pub trait TutorDriver: Send + Sync {
    /// Drive one student turn. A driver may answer, stay quiet, ask one question
    /// through its tool, or request a non-message action. It cannot send.
    async fn drive_turn(&self, request: &TutorRequest) -> PortResult<TurnOutcome>;

    /// Run one content-only research tool directly. This lets an operator use
    /// the exact same safe research tools the model uses, without exposing the
    /// network adapter to the use case. Drivers without research support fail
    /// closed; the use case sends a bounded unavailability reply.
    async fn run_research(&self, _command: ResearchCommand) -> PortResult<String> {
        Err(crate::error::PortError::Unavailable(
            "research is not supported by this driver".to_owned(),
        ))
    }

    /// Prepare bounded evidence for a due topic before its opening is written.
    /// The default is an empty bundle so offline drivers still open lessons.
    /// Drivers with research support use their own tool executor; group text is
    /// never a source for this call.
    async fn prepare_lesson_research(
        &self,
        context: &LessonContext,
    ) -> PortResult<LessonResearchBundle> {
        Ok(LessonResearchBundle::empty(
            context.topic.id.clone(),
            context.now,
        ))
    }

    /// Compose the opening message for a due topic. Adapters that cannot reason
    /// (offline echo/rule) fall back to the operator's brief verbatim; the
    /// model-backed adapter writes a tutorial and may research with tools.
    async fn compose_lesson(&self, context: &LessonContext) -> PortResult<String> {
        Ok(context.topic.body.clone())
    }

    /// Fold older session events into a short summary. The default adapter is
    /// deterministic; the model adapter may use one bounded compaction call.
    async fn compact(
        &self,
        previous: &SessionSummary,
        events: &[SessionEvent],
    ) -> PortResult<SessionSummary> {
        let mut lines = Vec::new();
        if !previous.is_empty() {
            lines.push(previous.as_str().to_owned());
        }
        for event in events {
            if !event.text.trim().is_empty() {
                lines.push(format!("{:?}: {}", event.kind, event.text));
            }
        }
        let joined = lines.join("\n");
        Ok(SessionSummary::new(
            joined.chars().take(2_000).collect::<String>(),
        ))
    }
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

/// Durable application state. Adapters own their schema and migrations.
#[async_trait]
pub trait StateRepository: Send + Sync {
    /// Cheap liveness check used by readiness probes. Must touch the backing
    /// store so a broken DB is visible to the control plane.
    async fn ping(&self) -> PortResult<()>;
    async fn is_duplicate(&self, id: &MessageId) -> PortResult<bool>;
    async fn mark_seen(&self, inbound: &Inbound) -> PortResult<()>;
    /// Append one bounded conversation turn. Speaker labels come from the use
    /// case, never from group text.
    async fn append_turn(&self, chat: &ChatId, turn: &ConversationTurn) -> PortResult<()>;
    /// Most recent `limit` turns in chronological order (oldest first).
    /// Adapters must never return more than `limit`.
    async fn recent_turns(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<ConversationTurn>>;
    /// Durable driver session for one group. There is no phase or classifier.
    async fn load_session(&self, chat: &ChatId) -> PortResult<Option<TutorSession>>;
    async fn save_session(&self, session: &TutorSession) -> PortResult<()>;
    /// Atomically append events with per-chat monotonic sequence numbers.
    async fn append_session_events(&self, chat: &ChatId, events: &[SessionEvent])
    -> PortResult<()>;
    /// Bounded, oldest-first event read for the driver.
    async fn session_events(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<SessionEvent>>;
    /// Drop all but the newest `keep` events after compaction.
    async fn trim_session_events(&self, chat: &ChatId, keep: usize) -> PortResult<()>;
    async fn load_topics(&self, chat: &ChatId) -> PortResult<Vec<Topic>>;
    /// Bounded cross-chat listing so an operator can see every lesson in one
    /// call. Callers must always supply a limit.
    async fn list_topics(&self, limit: usize) -> PortResult<Vec<Topic>>;
    async fn save_topic(&self, topic: &Topic) -> PortResult<()>;
    /// Pending topics whose cursor is due, oldest first and never more than
    /// `limit`. The subject matter stays in the stored topic body.
    async fn list_due_topics(&self, now: Timestamp, limit: usize) -> PortResult<Vec<Topic>>;
    /// Atomically moves a topic's cursor. Used after a send succeeds so a topic
    /// does not repeat on the next tick.
    async fn advance_topic(
        &self,
        id: &SkillId,
        next_due: Timestamp,
        status: TopicStatus,
    ) -> PortResult<()>;
    async fn append_audit(&self, event: &AuditEvent) -> PortResult<()>;
    /// Newest-first audit read. `limit` is a caller-side safety bound; adapters
    /// must never return more events than requested.
    async fn list_audit(&self, limit: usize) -> PortResult<Vec<AuditEvent>>;
    async fn save_approval(&self, approval: &ApprovalRequest) -> PortResult<()>;
    async fn load_approval(&self, id: &str) -> PortResult<Option<ApprovalRequest>>;
    async fn list_approvals(&self) -> PortResult<Vec<ApprovalRequest>>;
    /// Pending -> Approved, but only when the fingerprint still matches. The
    /// implementation must make the check and the transition one atomic step.
    async fn consume_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>>;
    /// Pending -> Denied, with the same fingerprint guard.
    async fn deny_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>>;
}

/// Append-only typed perception and trace headers (ADR-0035).
///
/// This is deliberately separate from `StateRepository`: legacy adapters keep
/// compiling unchanged, and the typed path never writes raw WhatsApp identity.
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
}

/// Control-plane side of approvals. Implemented by the agent use case; the HTTP
/// adapter depends only on this port, never on the agent crate.
#[async_trait]
pub trait ApprovalPort: Send + Sync {
    async fn pending(&self) -> PortResult<Vec<ApprovalRequest>>;
    async fn approve(&self, id: &str, fingerprint: &str) -> PortResult<()>;
    async fn deny(&self, id: &str, fingerprint: &str) -> PortResult<()>;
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
