//! Std-only test doubles. These live in the domain so every adapter and use case
//! can test against the same contracts without a database or a network.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;

use crate::config::Settings;
use crate::error::PortResult;
use crate::model::ChatKind;
use crate::model::{
    ApprovalRequest, ApprovalStatus, AuditEvent, CapabilityContext, ChatId, ConversationTurn,
    GroupInfo, Inbound, JobId, MessageId, Participant, ReactionRequest, Role, RuntimeEvent,
    ScheduledSend, SendReceipt, SendRequest, SessionEvent, Skill, SkillId, Timestamp, Topic,
    TopicStatus, TurnOutcome, TutorRequest, TutorSession,
};
use crate::observation::{
    ActorClass, CapabilityView, ContentKind, EvidenceRef, LabeledText, MessageFlagsView,
    OpaqueActorRef, OpaqueChatRef, OpaqueMessageRef, OpaqueRef, SenderForm, SourceSurface,
    TraceRecord, TraceRef, TrustLabel, TutorObservation,
};
use crate::ports::{
    Clock, ConfigProvider, EventPublisher, GroupMutator, GroupReader, IdGen, InboundStream,
    LessonWriter, MessageSink, ObservationStore, ReactionSink, ScheduleSink, SecretReader,
    SkillSource, StateRepository, TopicSource, TutorDriver,
};

/// Wall-clock implementation used by the composition root.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        Timestamp::from_secs(secs)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

#[derive(Debug, Default)]
pub struct SequentialIdGen {
    next: Mutex<u64>,
}

impl IdGen for SequentialIdGen {
    fn new_id(&self) -> String {
        let mut guard = self.next.lock().expect("test mutex");
        *guard += 1;
        format!("id-{guard}")
    }
}

#[derive(Debug)]
pub struct FixedConfig(pub Settings);

#[async_trait]
impl ConfigProvider for FixedConfig {
    fn snapshot(&self) -> Settings {
        self.0.clone()
    }

    async fn changed(&self) -> PortResult<Settings> {
        Ok(self.0.clone())
    }
}

/// Driver that always replies with a deterministic echo. Useful for wiring tests.
#[derive(Debug, Default)]
pub struct EchoReasoner;

#[async_trait]
impl TutorDriver for EchoReasoner {
    async fn drive_turn(&self, request: &TutorRequest) -> PortResult<TurnOutcome> {
        Ok(TurnOutcome {
            text: Some(format!("echo: {}", request.inbound.text)),
            steps: 1,
            ..TurnOutcome::default()
        })
    }
}

#[derive(Debug, Default)]
struct SinkInner {
    sent: Vec<SendRequest>,
    scheduled: Vec<ScheduledSend>,
    revoked: Vec<MessageId>,
    removed: Vec<Participant>,
    reacted: Vec<ReactionRequest>,
    inbound: Vec<Inbound>,
}

/// Records all side effects for assertions. Implements every outbound port plus
/// `InboundStream` so a whole use-case test needs no external service.
#[derive(Debug, Default)]
pub struct RecordingTransport {
    inner: Mutex<SinkInner>,
}

impl RecordingTransport {
    pub fn inject(&self, inbound: Inbound) {
        self.inner.lock().expect("test mutex").inbound.push(inbound);
    }

    pub fn sent(&self) -> Vec<SendRequest> {
        self.inner.lock().expect("test mutex").sent.clone()
    }

    pub fn scheduled(&self) -> Vec<ScheduledSend> {
        self.inner.lock().expect("test mutex").scheduled.clone()
    }

    pub fn revoked(&self) -> Vec<MessageId> {
        self.inner.lock().expect("test mutex").revoked.clone()
    }

    pub fn removed(&self) -> Vec<Participant> {
        self.inner.lock().expect("test mutex").removed.clone()
    }

    pub fn reacted(&self) -> Vec<ReactionRequest> {
        self.inner.lock().expect("test mutex").reacted.clone()
    }
}

#[async_trait]
impl InboundStream for RecordingTransport {
    async fn next(&self) -> PortResult<Option<Inbound>> {
        Ok(self.inner.lock().expect("test mutex").inbound.pop())
    }
}

#[async_trait]
impl MessageSink for RecordingTransport {
    async fn send(&self, request: &SendRequest) -> PortResult<SendReceipt> {
        let mut inner = self.inner.lock().expect("test mutex");
        inner.sent.push(request.clone());
        Ok(SendReceipt {
            job: JobId::try_new(format!("job-{}", inner.sent.len()))
                .expect("generated id is valid"),
            accepted_at: Timestamp::from_secs(0),
        })
    }
}

#[async_trait]
impl ReactionSink for RecordingTransport {
    async fn react(&self, request: &ReactionRequest) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .reacted
            .push(request.clone());
        Ok(())
    }
}

#[async_trait]
impl ScheduleSink for RecordingTransport {
    async fn send_at(&self, request: &SendRequest, at: Timestamp) -> PortResult<ScheduledSend> {
        let mut inner = self.inner.lock().expect("test mutex");
        let scheduled = ScheduledSend {
            job: JobId::try_new(format!("job-{}", inner.scheduled.len() + 1))
                .expect("generated id is valid"),
            request: request.clone(),
            at,
        };
        inner.scheduled.push(scheduled.clone());
        Ok(scheduled)
    }
}

#[async_trait]
impl GroupReader for RecordingTransport {
    async fn info(&self, chat: &ChatId) -> PortResult<GroupInfo> {
        Ok(GroupInfo {
            chat: chat.clone(),
            subject: String::new(),
            participants: Vec::new(),
        })
    }
}

#[async_trait]
impl GroupMutator for RecordingTransport {
    async fn revoke(&self, _chat: &ChatId, message: &MessageId) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .revoked
            .push(message.clone());
        Ok(())
    }

    async fn remove(&self, _chat: &ChatId, sender: &Participant) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .removed
            .push(sender.clone());
        Ok(())
    }

    async fn set_role(&self, _chat: &ChatId, _sender: &Participant, _role: Role) -> PortResult<()> {
        Ok(())
    }
}

#[derive(Debug, Default)]
struct StateInner {
    seen: HashSet<String>,
    topics: HashMap<String, Vec<Topic>>,
    turns: HashMap<String, Vec<ConversationTurn>>,
    sessions: HashMap<String, TutorSession>,
    session_events: HashMap<String, Vec<SessionEvent>>,
    audit: Vec<AuditEvent>,
    approvals: HashMap<String, ApprovalRequest>,
    observations: HashMap<(String, u64, String), String>,
    traces: HashMap<String, TraceRecord>,
    trace_sequences: HashMap<u64, String>,
}

#[derive(Debug, Default)]
pub struct InMemoryState {
    inner: Mutex<StateInner>,
}

impl InMemoryState {
    pub fn audit(&self) -> Vec<AuditEvent> {
        self.inner.lock().expect("test mutex").audit.clone()
    }
}

#[async_trait]
impl StateRepository for InMemoryState {
    async fn ping(&self) -> PortResult<()> {
        Ok(())
    }

    async fn is_duplicate(&self, id: &MessageId) -> PortResult<bool> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .seen
            .contains(id.as_str()))
    }

    async fn mark_seen(&self, inbound: &Inbound) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .seen
            .insert(inbound.id.as_str().to_owned());
        Ok(())
    }

    async fn append_turn(&self, chat: &ChatId, turn: &ConversationTurn) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .turns
            .entry(chat.as_str().to_owned())
            .or_default()
            .push(turn.clone());
        Ok(())
    }

    async fn recent_turns(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<ConversationTurn>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .turns
            .get(chat.as_str())
            .map(|turns| turns.iter().rev().take(limit).rev().cloned().collect())
            .unwrap_or_default())
    }

    async fn load_session(&self, chat: &ChatId) -> PortResult<Option<TutorSession>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .sessions
            .get(chat.as_str())
            .cloned())
    }

    async fn save_session(&self, session: &TutorSession) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .sessions
            .insert(session.chat.as_str().to_owned(), session.clone());
        Ok(())
    }

    async fn append_session_events(
        &self,
        chat: &ChatId,
        events: &[SessionEvent],
    ) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        let stored = inner
            .session_events
            .entry(chat.as_str().to_owned())
            .or_default();
        for event in events {
            let seq = stored.len() as u64 + 1;
            stored.push(SessionEvent {
                id: format!("session-event-{seq}"),
                chat: chat.clone(),
                seq,
                at: event.at,
                kind: event.kind,
                text: event.text.clone(),
            });
        }
        Ok(())
    }

    async fn session_events(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<SessionEvent>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .session_events
            .get(chat.as_str())
            .map(|events| events.iter().rev().take(limit).rev().cloned().collect())
            .unwrap_or_default())
    }

    async fn trim_session_events(&self, chat: &ChatId, keep: usize) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        if let Some(events) = inner.session_events.get_mut(chat.as_str())
            && events.len() > keep
        {
            let drop = events.len() - keep;
            events.drain(0..drop);
        }
        Ok(())
    }

    async fn load_topics(&self, chat: &ChatId) -> PortResult<Vec<Topic>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .topics
            .get(chat.as_str())
            .cloned()
            .unwrap_or_default())
    }

    async fn list_topics(&self, limit: usize) -> PortResult<Vec<Topic>> {
        let mut topics: Vec<Topic> = self
            .inner
            .lock()
            .expect("test mutex")
            .topics
            .values()
            .flatten()
            .cloned()
            .collect();
        topics.sort_by(|left, right| {
            left.next_due
                .cmp(&right.next_due)
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        });
        topics.truncate(limit);
        Ok(topics)
    }

    async fn save_topic(&self, topic: &Topic) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        let list = inner
            .topics
            .entry(topic.chat.as_str().to_owned())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|item| item.id == topic.id) {
            *existing = topic.clone();
        } else {
            list.push(topic.clone());
        }
        Ok(())
    }

    async fn list_due_topics(&self, now: Timestamp, limit: usize) -> PortResult<Vec<Topic>> {
        let mut due: Vec<Topic> = self
            .inner
            .lock()
            .expect("test mutex")
            .topics
            .values()
            .flatten()
            .filter(|topic| topic.status == TopicStatus::Pending && topic.next_due <= now)
            .cloned()
            .collect();
        due.sort_by(|left, right| {
            left.next_due
                .cmp(&right.next_due)
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        });
        due.truncate(limit);
        Ok(due)
    }

    async fn advance_topic(
        &self,
        id: &SkillId,
        next_due: Timestamp,
        status: TopicStatus,
    ) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        for list in inner.topics.values_mut() {
            if let Some(topic) = list.iter_mut().find(|topic| topic.id == *id) {
                topic.next_due = next_due;
                topic.status = status;
                return Ok(());
            }
        }
        Ok(())
    }

    async fn append_audit(&self, event: &AuditEvent) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .audit
            .push(event.clone());
        Ok(())
    }

    async fn list_audit(&self, limit: usize) -> PortResult<Vec<AuditEvent>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .audit
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }

    async fn save_approval(&self, approval: &ApprovalRequest) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .approvals
            .insert(approval.id.clone(), approval.clone());
        Ok(())
    }

    async fn load_approval(&self, id: &str) -> PortResult<Option<ApprovalRequest>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .approvals
            .get(id)
            .cloned())
    }

    async fn list_approvals(&self) -> PortResult<Vec<ApprovalRequest>> {
        let mut approvals: Vec<_> = self
            .inner
            .lock()
            .expect("test mutex")
            .approvals
            .values()
            .cloned()
            .collect();
        approvals.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(approvals)
    }

    async fn consume_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>> {
        let mut inner = self.inner.lock().expect("test mutex");
        let Some(approval) = inner.approvals.get_mut(id) else {
            return Ok(None);
        };
        if approval.status != ApprovalStatus::Pending || approval.fingerprint != fingerprint {
            return Ok(None);
        }
        approval.status = ApprovalStatus::Approved;
        Ok(Some(approval.clone()))
    }

    async fn deny_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>> {
        let mut inner = self.inner.lock().expect("test mutex");
        let Some(approval) = inner.approvals.get_mut(id) else {
            return Ok(None);
        };
        if approval.status != ApprovalStatus::Pending || approval.fingerprint != fingerprint {
            return Ok(None);
        }
        approval.status = ApprovalStatus::Denied;
        Ok(Some(approval.clone()))
    }
}

fn typed_observation_key(observation: &TutorObservation) -> PortResult<(String, u64, String)> {
    let surface = serde_json::to_string(&observation.source_surface)
        .map_err(|err| crate::error::PortError::Backend(err.to_string()))?;
    Ok((
        observation.trace_ref.as_str().to_owned(),
        observation.sequence,
        surface,
    ))
}

#[async_trait]
impl ObservationStore for InMemoryState {
    async fn append_observation(&self, observation: &TutorObservation) -> PortResult<()> {
        let key = typed_observation_key(observation)?;
        let payload = serde_json::to_string(observation)
            .map_err(|err| crate::error::PortError::Backend(err.to_string()))?;
        let mut inner = self.inner.lock().expect("test mutex");
        if let Some(existing) = inner.observations.get(&key) {
            return if existing == &payload {
                Ok(())
            } else {
                Err(crate::error::PortError::Invalid(
                    "conflicting observation append".to_owned(),
                ))
            };
        }
        inner.observations.insert(key, payload);
        Ok(())
    }

    async fn observation(
        &self,
        trace_ref: &TraceRef,
        sequence: u64,
    ) -> PortResult<Option<TutorObservation>> {
        let inner = self.inner.lock().expect("test mutex");
        let surfaces: Vec<String> = inner
            .observations
            .keys()
            .filter(|(stored_ref, stored_sequence, _)| {
                stored_ref == trace_ref.as_str() && *stored_sequence == sequence
            })
            .map(|(_, _, surface)| surface.clone())
            .collect();
        let Some(surface) = surfaces.first() else {
            return Ok(None);
        };
        let payload = inner
            .observations
            .get(&(trace_ref.as_str().to_owned(), sequence, surface.clone()))
            .expect("discovered observation key");
        serde_json::from_str(payload)
            .map(Some)
            .map_err(|err| crate::error::PortError::Backend(err.to_string()))
    }

    async fn append_trace(&self, trace: &TraceRecord) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        if let Some(existing) = inner.traces.get(trace.trace_ref.as_str()) {
            return if existing == trace {
                Ok(())
            } else {
                Err(crate::error::PortError::Invalid(
                    "conflicting trace append".to_owned(),
                ))
            };
        }
        if let Some(existing_ref) = inner.trace_sequences.get(&trace.sequence_for_lookup())
            && existing_ref != trace.trace_ref.as_str()
        {
            return Err(crate::error::PortError::Invalid(
                "two traces for one sequence".to_owned(),
            ));
        }
        inner.trace_sequences.insert(
            trace.sequence_for_lookup(),
            trace.trace_ref.as_str().to_owned(),
        );
        inner
            .traces
            .insert(trace.trace_ref.as_str().to_owned(), trace.clone());
        Ok(())
    }

    async fn trace(&self, trace_ref: &TraceRef) -> PortResult<Option<TraceRecord>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .traces
            .get(trace_ref.as_str())
            .cloned())
    }

    async fn trace_for_sequence(&self, sequence: u64) -> PortResult<Option<TraceRecord>> {
        let inner = self.inner.lock().expect("test mutex");
        let Some(trace_ref) = inner.trace_sequences.get(&sequence) else {
            return Ok(None);
        };
        Ok(inner.traces.get(trace_ref).cloned())
    }
}

/// Skill source for tests. Production skills come from `wa-config::FileSkillSource`.
#[derive(Debug, Default)]
pub struct FixedSkills(pub Vec<Skill>);

impl SkillSource for FixedSkills {
    fn load(&self) -> PortResult<Vec<Skill>> {
        Ok(self.0.clone())
    }
}

/// Drops live notifications. Used where a test only cares about state.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopEvents;

impl EventPublisher for NoopEvents {
    fn publish(&self, _event: RuntimeEvent) {}
}

/// Captures live notifications so use-case tests can assert the SSE surface.
#[derive(Debug, Default)]
pub struct RecordingEvents {
    events: Mutex<Vec<RuntimeEvent>>,
}

impl RecordingEvents {
    pub fn events(&self) -> Vec<RuntimeEvent> {
        self.events.lock().expect("test mutex").clone()
    }
}

impl EventPublisher for RecordingEvents {
    fn publish(&self, event: RuntimeEvent) {
        self.events.lock().expect("test mutex").push(event);
    }
}

/// Lesson writer for scheduler tests. It records the topics it was asked to
/// open and never touches a model or a transport.
#[derive(Debug, Default)]
pub struct RecordingLessons {
    opened: Mutex<Vec<Topic>>,
    fail: bool,
}

impl RecordingLessons {
    pub fn failing() -> Self {
        Self {
            opened: Mutex::new(Vec::new()),
            fail: true,
        }
    }

    pub fn opened(&self) -> Vec<Topic> {
        self.opened.lock().expect("test mutex").clone()
    }
}

#[async_trait]
impl LessonWriter for RecordingLessons {
    async fn open_topic(&self, topic: &Topic) -> PortResult<bool> {
        if self.fail {
            return Err(crate::PortError::Unavailable(
                "lesson writer unavailable".to_owned(),
            ));
        }
        self.opened.lock().expect("test mutex").push(topic.clone());
        Ok(true)
    }
}

/// Topic source for tests. Production topics come from `wa-config::FileTopicSource`.
#[derive(Debug, Default)]
pub struct FixedTopics(pub Vec<Topic>);

impl TopicSource for FixedTopics {
    fn load(&self) -> PortResult<Vec<Topic>> {
        Ok(self.0.clone())
    }
}

/// Secret reader for tests. Production secrets come from `wa-config::EnvSecrets`.
#[derive(Debug, Default)]
pub struct FixedSecrets(pub HashMap<String, String>);

impl SecretReader for FixedSecrets {
    fn read(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// Deterministic typed observation for adapter conformance tests. It carries
/// only opaque refs and labeled text, never a raw WhatsApp identity.
pub fn sample_observation(source: SourceSurface, sequence: u64) -> TutorObservation {
    TutorObservation {
        sequence,
        observed_at: Timestamp::from_secs(1_700_000_000),
        source_surface: source,
        chat_ref: OpaqueChatRef::new(1, 1),
        chat_kind: ChatKind::Group,
        actor: ActorClass::KnownStudent,
        actor_ref: OpaqueActorRef::new(1, 2),
        sender_form: SenderForm::Pn,
        push_name: None,
        is_from_me: false,
        content: ContentKind::Text {
            body: LabeledText::new(
                "typed observation sample",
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
            version: "4:test".to_owned(),
        },
        discourse: None,
        evidence_refs: Vec::new(),
        trace_ref: TraceRef::new(1, sequence),
    }
}

pub fn sample_request() -> TutorRequest {
    let inbound = Inbound {
        id: MessageId::try_new("msg-1").expect("valid"),
        chat: ChatId::try_new("120363414161396572@g.us").expect("valid"),
        chat_kind: crate::model::ChatKind::Group,
        sender: crate::model::SenderId::try_new("sender-1").expect("valid"),
        text: "Good morning class".to_owned(),
        flags: crate::model::MessageFlags::default(),
        received_at: Timestamp::from_secs(1_700_000_000),
        reply_to: None,
    };
    TutorRequest {
        environment: CapabilityContext::new(&inbound, &[]),
        inbound,
        task: crate::model::TaskKind::Reply,
        topic: None,
        events: Vec::new(),
        summary: crate::model::SessionSummary::default(),
        open_question: None,
        skills: Vec::new(),
        research_digest: None,
        now: Timestamp::from_secs(1_700_000_000),
        settings: Settings::default(),
    }
}
