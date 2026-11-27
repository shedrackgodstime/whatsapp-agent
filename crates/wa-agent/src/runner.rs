//! The one authority-led typed use case.
//!
//! Every inbound surface becomes a `TutorObservation`. The model supplies
//! content only; this module decides action kind, referent, approval, binding,
//! presentation and side effects. There is no classifier, prose summary, or
//! fallback path.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::error::PortError;
use wa_domain::model::{AuditEvent, ChatId, RuntimeEvent, Timestamp, Topic, TopicStatus};
use wa_domain::observation::authority::{DecisionContext, decide};
use wa_domain::observation::capability::CapabilityRegistry;
use wa_domain::observation::validation::{
    bind, bound_target_ref, bound_text, canonical_content_hash, validate,
};
use wa_domain::observation::{
    Approval, ApprovalFingerprint, ApprovalPolicy, ApprovalRef, ApprovalState, BoundAction,
    CapabilityView, ContentKind, ControlKind, EvidenceRecord, EvidenceRef, LabeledEvidence,
    LabeledText, ModelText, ModerationAction, OpaqueRef, Provenance, SourceKind, StateMutation,
    TraceAttempt, TraceMode, TraceOutcome, TraceRecord, TrustLabel, TutorAction, TutorObservation,
    TypedSessionEvent, ValidationContext, ValidationResult, WorkingSet, chat_ref_for,
    topic_ref_for,
};
use wa_domain::policy::is_chat_allowed;
use wa_domain::ports::{
    ActionSink, ApprovalPort, Clock, ConfigProvider, ContentComposer, EventPublisher, IdGen,
    LessonComposer, LessonWriter, ObservationStore, ObservationStream, ObservedEvent,
    ResearchRunner, SkillSource, TypedStateRepository,
};

use crate::error::AgentError;
use crate::rate_limit::RateLimitTable;

const TYPED_EVENT_WINDOW: usize = 64;
const MAX_REPLY_CHARS: usize = 4000;

/// One immutable trace attempt. Grouped so appending a trace has a single typed
/// input rather than a positional list of optional decisions.
struct Attempt<'a> {
    trace: &'a TraceRecord,
    event: &'a ObservedEvent,
    action: &'a TutorAction,
    validation: &'a ValidationResult,
    working_set: &'a WorkingSet,
    referent: Option<wa_domain::observation::ReferentResolution>,
    approval: Option<Approval>,
    bound: Option<BoundAction>,
    outcome: TraceOutcome,
}

pub struct Agent {
    observations: Arc<dyn ObservationStream>,
    actions: Arc<dyn ActionSink>,
    research: Arc<dyn ResearchRunner>,
    lessons: Arc<dyn LessonComposer>,
    state: Arc<dyn TypedStateRepository>,
    store: Arc<dyn ObservationStore>,
    config: Arc<dyn ConfigProvider>,
    skills: Arc<dyn SkillSource>,
    composer: Arc<dyn ContentComposer>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<dyn EventPublisher>,
    generation: u64,
    rate_limits: RateLimitTable,
    chat_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        observations: Arc<dyn ObservationStream>,
        actions: Arc<dyn ActionSink>,
        research: Arc<dyn ResearchRunner>,
        lessons: Arc<dyn LessonComposer>,
        state: Arc<dyn TypedStateRepository>,
        store: Arc<dyn ObservationStore>,
        config: Arc<dyn ConfigProvider>,
        skills: Arc<dyn SkillSource>,
        composer: Arc<dyn ContentComposer>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<dyn EventPublisher>,
        generation: u64,
    ) -> Self {
        Self {
            observations,
            actions,
            research,
            lessons,
            state,
            store,
            config,
            skills,
            composer,
            clock,
            ids,
            events,
            generation,
            rate_limits: RateLimitTable::default(),
            chat_locks: Mutex::new(HashMap::new()),
        }
    }

    /// The transport stream never returns raw `Inbound`. It returns one
    /// observation plus binder-only raw identity for trusted state keys.
    pub async fn next(&self) -> PortResult<ObservedEvent> {
        self.observations.next().await
    }

    /// Handle one typed observation end to end.
    pub async fn handle(&self, event: ObservedEvent) -> Result<(), AgentError> {
        let chat_lock = self.chat_lock(&event.raw.chat);
        let _guard = chat_lock.lock().await;
        self.handle_serial(event).await
    }

    fn chat_lock(&self, chat: &ChatId) -> Arc<AsyncMutex<()>> {
        let mut locks = self.chat_locks.lock().expect("chat lock mutex");
        Arc::clone(locks.entry(chat.as_str().to_owned()).or_default())
    }

    async fn handle_serial(&self, event: ObservedEvent) -> Result<(), AgentError> {
        let settings = self.config.snapshot();
        settings
            .validate()
            .map_err(|err| PortError::Invalid(err.to_string()))?;

        let observation = &event.observation;
        if self.state.is_duplicate(&event.raw.message).await? {
            tracing::debug!(id = %event.raw.message, "duplicate ignored");
            return Ok(());
        }
        self.store.append_observation(observation).await?;
        let initial_trace =
            TraceRecord::from_observation(observation, TraceMode::Live, TraceOutcome::Silent);
        self.store.append_trace(&initial_trace).await?;

        if !settings.tutor_enabled || !is_chat_allowed(&event.raw.chat, &settings) {
            let action = TutorAction::Silence {
                reason: wa_domain::observation::SilenceReason::PolicyDenied,
            };
            let validation = ValidationResult::Valid {
                action_ref: wa_domain::observation::ActionRef::from_digest(0, b"policy-denied"),
            };
            let working_set = WorkingSet::from_events(
                &[],
                event.observation.capability.clone(),
                event.observation.discourse,
                vec![event.observation.message_ref()],
            );
            self.append_attempt(Attempt {
                trace: &initial_trace,
                event: &event,
                action: &action,
                validation: &validation,
                working_set: &working_set,
                referent: None,
                approval: None,
                bound: None,
                outcome: TraceOutcome::Denied,
            })
            .await?;
            return Ok(());
        }
        self.state.mark_seen(&event).await?;

        let now = self.clock.now();
        let capability = CapabilityRegistry::new(&settings, self.generation)
            .view()
            .clone();
        let evidence_records = event.evidence.clone();
        self.state
            .append_evidence(&event.raw.chat, &evidence_records)
            .await?;

        let typed_events = self
            .state
            .typed_events(&event.raw.chat, TYPED_EVENT_WINDOW)
            .await?;
        let mut working_set = WorkingSet::from_events(
            &typed_events,
            capability.clone(),
            observation.discourse,
            vec![observation.message_ref()],
        );
        let mut evidence_refs: Vec<EvidenceRef> = evidence_records
            .iter()
            .map(|record| record.evidence_ref.clone())
            .collect();
        evidence_refs.extend(observation.evidence_refs.iter().cloned());
        for reference in evidence_refs {
            if !working_set.evidence.contains(&reference) {
                working_set.evidence.push(reference);
            }
        }
        let stored_evidence = self
            .state
            .evidence(&event.raw.chat, &working_set.evidence)
            .await?;
        let labeled_evidence: Vec<LabeledEvidence> =
            stored_evidence.into_iter().map(Into::into).collect();
        let skills = self.labeled_skills()?;
        let fresh_line_used_at = self.state.last_fresh_line(&event.raw.chat).await?;
        let referent =
            wa_domain::observation::referent::resolve_referent(observation, &working_set);
        working_set.referent = Some(referent.clone());

        let rate_limited = !self.rate_limits.allow(
            &format!("{}:{}", event.raw.chat.as_str(), event.raw.sender.as_str()),
            now,
            settings.limits.max_messages_per_minute,
        );
        let actor_allowed =
            !observation.is_from_me && observation.actor != wa_domain::observation::ActorClass::Own;
        let reply_equivalent = reply_equivalent(observation, &event, &settings);
        let decision = DecisionContext {
            observation: observation.clone(),
            working_set: working_set.clone(),
            settings: settings.clone(),
            skills,
            evidence: labeled_evidence.clone(),
            fresh_line_used_at,
            now,
        };
        let action = decide(&decision, self.composer.as_ref()).await?;

        let effective_kind = action.action_kind();
        let required = required_approval(&action, reply_equivalent, &capability);
        let approval_state = if required {
            ApprovalState::Missing
        } else {
            ApprovalState::NotRequired
        };
        let context = ValidationContext {
            actor_allowed,
            chat_ref: observation.chat_ref.clone(),
            current_message_ref: observation.message_ref(),
            actor_ref: observation.actor_ref.clone(),
            working_set,
            capability,
            evidence_records: labeled_evidence,
            rate_limited,
            duplicate: false,
            approval_state,
            reply_equivalent,
            trace_ref: observation.trace_ref.clone(),
        };
        let validation = validate(&action, &context);

        match &validation {
            ValidationResult::Denied {
                reason: wa_domain::observation::ValidationDenyReason::ApprovalRequired,
                ..
            } => {
                let bound = bind(&action, &context);
                let kind = effective_kind.unwrap_or(wa_domain::observation::ActionKind::Reply);
                let effective_kind = if reply_equivalent {
                    wa_domain::observation::ActionKind::Reply
                } else {
                    kind
                };
                let approval = self.new_approval(&event, &bound, effective_kind, now, &settings);
                self.state.save_approval(&approval).await?;
                self.events.publish(RuntimeEvent {
                    kind: "approval.pending".to_owned(),
                    chat: Some(event.raw.chat.clone()),
                    detail: approval.approval_ref.as_str().to_owned(),
                });
                self.append_attempt(Attempt {
                    trace: &initial_trace,
                    event: &event,
                    action: &action,
                    validation: &validation,
                    working_set: &context.working_set,
                    referent: Some(referent.clone()),
                    approval: Some(approval),
                    bound: None,
                    outcome: TraceOutcome::PendingApproval,
                })
                .await?;
                return Ok(());
            }
            ValidationResult::Denied { .. } => {
                self.append_attempt(Attempt {
                    trace: &initial_trace,
                    event: &event,
                    action: &action,
                    validation: &validation,
                    working_set: &context.working_set,
                    referent: Some(referent.clone()),
                    approval: None,
                    bound: None,
                    outcome: TraceOutcome::Denied,
                })
                .await?;
                return Ok(());
            }
            ValidationResult::Valid { .. } => {}
            _ => {
                self.append_attempt(Attempt {
                    trace: &initial_trace,
                    event: &event,
                    action: &action,
                    validation: &validation,
                    working_set: &context.working_set,
                    referent: Some(referent.clone()),
                    approval: None,
                    bound: None,
                    outcome: TraceOutcome::Denied,
                })
                .await?;
                return Ok(());
            }
        }

        let bound = bind(&action, &context).presented();
        let outcome = self.execute_bound(&bound, &event, &action, now).await?;
        self.append_attempt(Attempt {
            trace: &initial_trace,
            event: &event,
            action: &action,
            validation: &validation,
            working_set: &context.working_set,
            referent: Some(referent.clone()),
            approval: None,
            bound: Some(bound.clone()),
            outcome,
        })
        .await?;
        Ok(())
    }

    fn labeled_skills(&self) -> PortResult<Vec<LabeledText>> {
        Ok(self
            .skills
            .load()?
            .into_iter()
            .map(|skill| {
                LabeledText::new(
                    format!("{}: {}", skill.name, skill.body),
                    TrustLabel::OperatorSeed,
                    OpaqueRef::Evidence(EvidenceRef::from_digest(
                        self.generation,
                        format!("skill:{}", skill.id.as_str()).as_bytes(),
                    )),
                )
            })
            .collect())
    }

    fn new_approval(
        &self,
        event: &ObservedEvent,
        bound: &BoundAction,
        kind: wa_domain::observation::ActionKind,
        now: Timestamp,
        settings: &Settings,
    ) -> Approval {
        let chat_ref = event.observation.chat_ref.clone();
        let target_ref = bound_target_ref(bound, &chat_ref);
        let hash = canonical_content_hash(&bound_text(bound));
        let capability_version = event.observation.capability.version.clone();
        let fingerprint = ApprovalFingerprint::new(
            &chat_ref,
            kind,
            target_ref.clone(),
            &hash,
            &capability_version,
        );
        let approval_ref = ApprovalRef::from_digest(0, fingerprint.as_str().as_bytes());
        let policy = ApprovalPolicy::default();
        let _ = settings;
        Approval {
            approval_ref,
            chat_ref,
            action_kind: kind,
            target_ref,
            bound_action: bound.clone(),
            fingerprint,
            capability_version,
            status: wa_domain::observation::ApprovalStatus::Pending,
            created_at: now,
            expires_at: Timestamp::from_secs(now.as_secs() + i64::from(policy.expiry_seconds)),
            consumed_at: None,
        }
    }

    async fn append_attempt(&self, input: Attempt<'_>) -> PortResult<()> {
        let mut attempt = TraceAttempt::new(
            1,
            input.event.observation.message_ref(),
            input.working_set,
            input.referent,
            Some(input.action.clone()),
            input.validation.clone(),
            input.outcome,
        );
        attempt.approval = input.approval;
        attempt.bound_action = input.bound;
        self.store
            .append_attempt(&input.trace.trace_ref, &attempt)
            .await
    }

    async fn execute_bound(
        &self,
        bound: &BoundAction,
        event: &ObservedEvent,
        action: &TutorAction,
        now: Timestamp,
    ) -> PortResult<TraceOutcome> {
        match bound {
            BoundAction::NoopBound { .. } => Ok(TraceOutcome::Silent),
            BoundAction::SendBound { text, .. } => {
                self.actions.execute(bound).await?;
                let text_ref = EvidenceRef::from_digest(self.generation, text.value.as_bytes());
                self.state
                    .append_typed_events(
                        &event.raw.chat,
                        &[TypedSessionEvent::TutorMessage {
                            observation_ref: event.observation.message_ref(),
                            text_ref,
                            intent_ref: wa_domain::observation::ActionRef::from_digest(
                                self.generation,
                                format!("{action:?}").as_bytes(),
                            ),
                        }],
                    )
                    .await?;
                if matches!(
                    action,
                    TutorAction::Answer {
                        content_kind: wa_domain::observation::AnswerContentKind::FreshLine,
                        ..
                    }
                ) {
                    self.state.record_fresh_line(&event.raw.chat, now).await?;
                }
                Ok(TraceOutcome::Sent)
            }
            BoundAction::QuestionBound {
                question_ref, text, ..
            } => {
                self.actions.execute(bound).await?;
                let _ = text;
                self.state
                    .append_typed_events(
                        &event.raw.chat,
                        &[TypedSessionEvent::QuestionAsked {
                            question_ref: question_ref.clone(),
                            fingerprint: wa_domain::model::QuestionFingerprint::try_new(
                                question_ref.as_str(),
                            )
                            .unwrap_or_default(),
                            occurred_at: now,
                        }],
                    )
                    .await?;
                Ok(TraceOutcome::Sent)
            }
            BoundAction::ReactBound { emoji, target, .. } => {
                self.actions.execute(bound).await?;
                self.state
                    .append_typed_events(
                        &event.raw.chat,
                        &[TypedSessionEvent::ReactionSent {
                            emoji: emoji.clone(),
                            target_ref: target.clone(),
                        }],
                    )
                    .await?;
                Ok(TraceOutcome::Sent)
            }
            BoundAction::ResearchBound {
                query, topic_ref, ..
            } => {
                let records = self.research.run(bound).await?;
                if records.is_empty() {
                    return Ok(TraceOutcome::Failed);
                }
                self.state
                    .append_evidence(&event.raw.chat, &records)
                    .await?;
                let mut evidence_refs: Vec<EvidenceRef> = records
                    .iter()
                    .map(|record| record.evidence_ref.clone())
                    .collect();
                evidence_refs.push(EvidenceRef::from_digest(
                    self.generation,
                    query.value.as_bytes(),
                ));
                let request = wa_domain::ports::CompositionRequest {
                    kind: wa_domain::observation::AnswerContentKind::Explanation,
                    working_set: WorkingSet::from_events(
                        &[],
                        event.observation.capability.clone(),
                        None,
                        vec![event.observation.message_ref()],
                    ),
                    evidence: records.into_iter().map(Into::into).collect(),
                    skills: self.labeled_skills()?,
                    settings: self.config.snapshot(),
                };
                let content = self.composer.compose(&request).await?;
                if content.value.trim().is_empty() {
                    return Ok(TraceOutcome::Failed);
                }
                let send = BoundAction::SendBound {
                    chat: event.observation.chat_ref.clone(),
                    reply_to_current: Some(event.observation.message_ref()),
                    text: truncate(content),
                    presentation_done: false,
                }
                .presented();
                self.actions.execute(&send).await?;
                let _ = topic_ref;
                Ok(TraceOutcome::Sent)
            }
            BoundAction::StateBound { mutation } => {
                self.apply_mutation(mutation, event, now).await?;
                if matches!(
                    mutation,
                    StateMutation::RecordModeration {
                        action: ModerationAction::Revoke | ModerationAction::Remove,
                        ..
                    }
                ) {
                    self.actions.execute(bound).await?;
                }
                Ok(TraceOutcome::Sent)
            }
            _ => Ok(TraceOutcome::Failed),
        }
    }

    async fn apply_mutation(
        &self,
        mutation: &StateMutation,
        event: &ObservedEvent,
        now: Timestamp,
    ) -> PortResult<()> {
        match mutation {
            StateMutation::CompleteTopic { topic_ref } => {
                if let Some(topic) = self.state.topic_by_ref(topic_ref).await? {
                    self.state
                        .advance_topic(&topic.id, now, TopicStatus::Done)
                        .await?;
                }
            }
            StateMutation::RecordModeration {
                moderation_ref,
                action,
                ..
            } => {
                self.state
                    .append_typed_events(
                        &event.raw.chat,
                        &[TypedSessionEvent::ModerationRequested {
                            moderation_ref: moderation_ref.clone(),
                        }],
                    )
                    .await?;
                self.append_audit(
                    &event.raw.chat,
                    "moderation.requested",
                    &format!("{action:?} {moderation_ref:?}"),
                    now,
                )
                .await?;
            }
            StateMutation::RecordAnswer { .. } | StateMutation::RecordRevision { .. } => {}
            _ => {}
        }
        Ok(())
    }

    async fn append_audit(
        &self,
        chat: &ChatId,
        kind: &str,
        detail: &str,
        now: Timestamp,
    ) -> PortResult<()> {
        let event = AuditEvent {
            id: self.ids.new_id(),
            at: now,
            chat: Some(chat.clone()),
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        };
        self.state.append_audit(&event).await?;
        self.events.publish(RuntimeEvent {
            kind: kind.to_owned(),
            chat: Some(chat.clone()),
            detail: detail.to_owned(),
        });
        Ok(())
    }
}

fn truncate(content: ModelText) -> ModelText {
    if content.value.chars().count() <= MAX_REPLY_CHARS {
        return content;
    }
    ModelText::new(
        content
            .value
            .chars()
            .take(MAX_REPLY_CHARS)
            .collect::<String>(),
    )
}

fn reply_equivalent(
    observation: &TutorObservation,
    event: &ObservedEvent,
    settings: &Settings,
) -> bool {
    let operator = settings
        .control_senders
        .iter()
        .any(|sender| sender == event.raw.sender.as_str());
    let command_reply = matches!(
        &observation.content,
        ContentKind::Control {
            command_kind: ControlKind::Reply { .. },
            ..
        }
    ) && observation.actor
        == wa_domain::observation::ActorClass::VerifiedOperator
        && operator;
    command_reply || observation.quoted.is_some()
}

fn required_approval(
    action: &TutorAction,
    reply_equivalent: bool,
    capability: &CapabilityView,
) -> bool {
    let reply_policy = capability
        .approval_required
        .contains(&wa_domain::observation::ActionKind::Reply);
    let policy = ApprovalPolicy::default();
    if reply_equivalent {
        return policy.requires_reply(true, reply_policy);
    }
    action
        .action_kind()
        .is_some_and(|kind| policy.requires(kind, reply_policy))
}

#[async_trait]
impl LessonWriter for Agent {
    async fn open_topic(&self, topic: &Topic) -> PortResult<bool> {
        let settings = self.config.snapshot();
        if !settings.tutor_enabled || !is_chat_allowed(&topic.chat, &settings) {
            return Ok(false);
        }
        let now = self.clock.now();
        let topic_ref = topic_ref_for(&topic.id);
        let evidence_ref = EvidenceRef::from_digest(self.generation, topic.body.as_bytes());
        let evidence = vec![EvidenceRecord {
            evidence_ref: evidence_ref.clone(),
            excerpt: LabeledText::new(
                topic.body.clone(),
                TrustLabel::OperatorSeed,
                OpaqueRef::Evidence(evidence_ref),
            ),
            provenance: Provenance {
                source_kind: SourceKind::OperatorSeed,
                fetched_at: now,
                topic_ref: Some(topic_ref.clone()),
                authority: wa_domain::observation::AuthorityLevel::CuratedSeed,
            },
            confidence: 100,
        }];
        let content = self.lessons.compose(topic, &evidence, &settings).await?;
        if truncate(content.clone()).value.trim().is_empty() {
            return Ok(false);
        }
        let chat = chat_ref_for(self.generation, topic.chat.as_str());
        let bound = BoundAction::SendBound {
            chat,
            reply_to_current: None,
            text: truncate(content),
            presentation_done: false,
        }
        .presented();
        self.actions.execute(&bound).await?;
        self.append_audit(
            &topic.chat,
            "lesson.opened",
            &format!("{} job={}", topic.title, topic.id.as_str()),
            now,
        )
        .await?;
        Ok(true)
    }
}

#[async_trait]
impl ApprovalPort for Agent {
    async fn pending(&self) -> PortResult<Vec<Approval>> {
        self.state.list_approvals().await
    }

    async fn approve(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<()> {
        let Some(approval) = self
            .state
            .consume_approval(approval_ref, fingerprint)
            .await?
        else {
            return Err(PortError::NotFound("approval".to_owned()));
        };
        if self.clock.now().as_secs() >= approval.expires_at.as_secs() {
            return Err(PortError::Invalid("approval expired".to_owned()));
        }
        let bound = approval.bound_action.presented();
        self.actions.execute(&bound).await?;
        self.events.publish(RuntimeEvent {
            kind: "approval.granted".to_owned(),
            chat: None,
            detail: approval.approval_ref.as_str().to_owned(),
        });
        Ok(())
    }

    async fn deny(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<()> {
        let Some(approval) = self.state.deny_approval(approval_ref, fingerprint).await? else {
            return Err(PortError::NotFound("approval".to_owned()));
        };
        self.events.publish(RuntimeEvent {
            kind: "approval.denied".to_owned(),
            chat: None,
            detail: approval.approval_ref.as_str().to_owned(),
        });
        Ok(())
    }
}
