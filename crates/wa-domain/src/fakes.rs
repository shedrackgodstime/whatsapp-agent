//! Std-only test doubles. These live in the domain so every adapter and use case
//! can test against the same contracts without a database or a network.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;

use crate::config::Settings;
use crate::error::PortResult;
use crate::model::{
    AuditEvent, ChatId, ChatKind, MessageId, RuntimeEvent, Skill, SkillId, Timestamp, Topic,
    TopicStatus,
};
use crate::observation::{
    ActorClass, Approval, ApprovalFingerprint, ApprovalRef, ApprovalStatus as TypedApprovalStatus,
    CapabilityView, ContentKind, EvidenceRecord, EvidenceRef, LabeledText, MessageFlagsView,
    OpaqueActorRef, OpaqueChatRef, OpaqueMessageRef, OpaqueRef, SenderForm, SourceSurface,
    TopicRef, TraceAttempt, TraceRecord, TraceRef, TrustLabel, TutorObservation, TypedSessionEvent,
    topic_ref_for,
};
use crate::ports::{
    Clock, ConfigProvider, EventPublisher, IdGen, LessonWriter, ObservationStore, ObservedEvent,
    SecretReader, SkillSource, TopicSource, TypedStateRepository,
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

#[derive(Debug, Default)]
struct StateInner {
    seen: HashSet<String>,
    topics: HashMap<String, Vec<Topic>>,
    audit: Vec<AuditEvent>,
    observations: HashMap<(String, u64, String), String>,
    traces: HashMap<String, TraceRecord>,
    trace_correlations: HashMap<String, String>,
    trace_sequences: HashMap<u64, Vec<String>>,
    typed_events: HashMap<String, Vec<TypedSessionEvent>>,
    typed_evidence: HashMap<String, HashMap<String, EvidenceRecord>>,
    typed_fresh_lines: HashMap<String, Timestamp>,
    typed_approvals: HashMap<String, Approval>,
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
        let correlation_key = serde_json::to_string(&trace.correlation_key)
            .map_err(|err| crate::error::PortError::Backend(err.to_string()))?;
        if let Some(existing_ref) = inner.trace_correlations.get(&correlation_key)
            && existing_ref != trace.trace_ref.as_str()
        {
            return Err(crate::error::PortError::Invalid(
                "two traces for one correlation key".to_owned(),
            ));
        }
        inner
            .trace_correlations
            .insert(correlation_key, trace.trace_ref.as_str().to_owned());
        inner
            .trace_sequences
            .entry(trace.sequence_for_lookup())
            .or_default()
            .push(trace.trace_ref.as_str().to_owned());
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
        let Some(trace_refs) = inner.trace_sequences.get(&sequence) else {
            return Ok(None);
        };
        let Some(trace_ref) = trace_refs.last() else {
            return Ok(None);
        };
        Ok(inner.traces.get(trace_ref).cloned())
    }

    async fn append_attempt(&self, trace_ref: &TraceRef, attempt: &TraceAttempt) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        let trace = inner
            .traces
            .get_mut(trace_ref.as_str())
            .ok_or_else(|| crate::error::PortError::NotFound("trace for attempt".to_owned()))?;
        if trace
            .attempts
            .iter()
            .any(|item| item.attempt == attempt.attempt)
        {
            return if trace.attempts.iter().any(|item| item == attempt) {
                Ok(())
            } else {
                Err(crate::error::PortError::Invalid(
                    "conflicting trace attempt".to_owned(),
                ))
            };
        }
        trace.attempts.push(attempt.clone());
        Ok(())
    }
}

#[async_trait]
impl TypedStateRepository for InMemoryState {
    async fn ping(&self) -> PortResult<()> {
        Ok(())
    }

    async fn is_duplicate(&self, message: &MessageId) -> PortResult<bool> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .seen
            .contains(message.as_str()))
    }

    async fn mark_seen(&self, event: &ObservedEvent) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        inner.seen.insert(event.raw.message.as_str().to_owned());
        Ok(())
    }

    async fn append_typed_events(
        &self,
        chat: &ChatId,
        events: &[TypedSessionEvent],
    ) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        inner
            .typed_events
            .entry(chat.as_str().to_owned())
            .or_default()
            .extend(events.iter().cloned());
        Ok(())
    }

    async fn typed_events(
        &self,
        chat: &ChatId,
        limit: usize,
    ) -> PortResult<Vec<TypedSessionEvent>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .typed_events
            .get(chat.as_str())
            .map(|events| events.iter().rev().take(limit).rev().cloned().collect())
            .unwrap_or_default())
    }

    async fn append_evidence(&self, chat: &ChatId, records: &[EvidenceRecord]) -> PortResult<()> {
        let mut inner = self.inner.lock().expect("test mutex");
        let stored = inner
            .typed_evidence
            .entry(chat.as_str().to_owned())
            .or_default();
        for record in records {
            let reference = record.evidence_ref.as_str().to_owned();
            if let Some(existing) = stored.get(&reference)
                && existing != record
            {
                return Err(crate::error::PortError::Invalid(
                    "conflicting evidence append".to_owned(),
                ));
            }
            stored.insert(reference, record.clone());
        }
        Ok(())
    }

    async fn evidence(
        &self,
        chat: &ChatId,
        refs: &[EvidenceRef],
    ) -> PortResult<Vec<EvidenceRecord>> {
        let inner = self.inner.lock().expect("test mutex");
        let Some(stored) = inner.typed_evidence.get(chat.as_str()) else {
            return Ok(Vec::new());
        };
        Ok(refs
            .iter()
            .filter_map(|reference| stored.get(reference.as_str()).cloned())
            .collect())
    }

    async fn last_fresh_line(&self, chat: &ChatId) -> PortResult<Option<Timestamp>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .typed_fresh_lines
            .get(chat.as_str())
            .copied())
    }

    async fn record_fresh_line(&self, chat: &ChatId, at: Timestamp) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .typed_fresh_lines
            .insert(chat.as_str().to_owned(), at);
        Ok(())
    }

    async fn topic_by_ref(&self, topic_ref: &TopicRef) -> PortResult<Option<Topic>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .topics
            .values()
            .flatten()
            .find(|topic| topic_ref_for(&topic.id) == *topic_ref)
            .cloned())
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

    async fn save_approval(&self, approval: &Approval) -> PortResult<()> {
        self.inner
            .lock()
            .expect("test mutex")
            .typed_approvals
            .insert(approval.approval_ref.as_str().to_owned(), approval.clone());
        Ok(())
    }

    async fn approval(&self, approval_ref: &ApprovalRef) -> PortResult<Option<Approval>> {
        Ok(self
            .inner
            .lock()
            .expect("test mutex")
            .typed_approvals
            .get(approval_ref.as_str())
            .cloned())
    }

    async fn list_approvals(&self) -> PortResult<Vec<Approval>> {
        let mut approvals: Vec<_> = self
            .inner
            .lock()
            .expect("test mutex")
            .typed_approvals
            .values()
            .cloned()
            .collect();
        approvals.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.approval_ref.as_str().cmp(right.approval_ref.as_str()))
        });
        Ok(approvals)
    }

    async fn consume_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>> {
        let mut inner = self.inner.lock().expect("test mutex");
        let Some(approval) = inner.typed_approvals.get_mut(approval_ref.as_str()) else {
            return Ok(None);
        };
        if approval.status != TypedApprovalStatus::Pending
            || !approval.integrity_ok()
            || approval.fingerprint != *fingerprint
        {
            return Ok(None);
        }
        approval.status = TypedApprovalStatus::Granted;
        approval.consumed_at = Some(Timestamp::from_secs(approval.created_at.as_secs()));
        Ok(Some(approval.clone()))
    }

    async fn deny_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>> {
        let mut inner = self.inner.lock().expect("test mutex");
        let Some(approval) = inner.typed_approvals.get_mut(approval_ref.as_str()) else {
            return Ok(None);
        };
        if approval.status != TypedApprovalStatus::Pending
            || !approval.integrity_ok()
            || approval.fingerprint != *fingerprint
        {
            return Ok(None);
        }
        approval.status = TypedApprovalStatus::Denied;
        Ok(Some(approval.clone()))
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
            version: "5:test".to_owned(),
        },
        discourse: None,
        evidence_refs: Vec::new(),
        trace_ref: TraceRef::new(1, sequence),
    }
}
