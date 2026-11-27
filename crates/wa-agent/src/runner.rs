//! The use-case orchestrator / driver host.
//!
//! It knows only domain ports. The model adapter drives one bounded turn and
//! returns intent; this module owns every side effect, binding all identifiers
//! to verified inbound state. There are no phases, classifiers, or extracted
//! question cursors here.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;
use wa_domain::PortResult;
use wa_domain::error::PortError;
use wa_domain::model::{
    ApprovalRequest, AuditEvent, CapabilityContext, ChatId, ConversationTurn, Inbound,
    LessonContext, ModAction, Participant, QuestionFingerprint, QuestionRecord,
    REACTION_EMOJI_ALLOWLIST, ReactionIntent, ReactionRequest, RejectReason, RequestedAction,
    RiskyAction, Role, RuntimeEvent, SendRequest, SessionEvent, SessionEventKind, SessionSummary,
    Speaker, TargetHandle, ToolCatalogEntry, Topic, TopicStatus, TurnOutcome, TutorRequest,
    TutorSession, operator_commands, tool_catalog,
};
use wa_domain::policy::{
    ControlCommand, Screening, approval_fingerprint, bind_risky_action, control_command,
    is_chat_allowed, is_control_sender, question_fingerprint, questions_are_similar,
    reply_requires_approval, screen,
};
use wa_domain::ports::{
    ApprovalPort, Clock, ConfigProvider, EventPublisher, GroupMutator, IdGen, LessonWriter,
    MessageSink, ReactionSink, ScheduleSink, SkillSource, StateRepository, TutorDriver,
};

use crate::error::AgentError;
use crate::rate_limit::RateLimitTable;

/// Bounded durable event window handed to the driver each turn.
const SESSION_EVENTS: usize = 48;
/// Compact once the window is full; keep a few recent events after folding.
const COMPACTION_EVENTS: usize = SESSION_EVENTS;
const COMPACTION_KEEP: usize = 8;
/// WhatsApp rejects very long bodies. Both adapters bound output; this is the
/// final deterministic guard before the transport.
const MAX_REPLY_CHARS: usize = 4000;
const MAX_LESSON_CHARS: usize = 4000;
const MAX_SUMMARY_CHARS: usize = 2000;
/// Topic titles are trusted local data, but a group-visible audit line is bounded.
const AUDIT_LABEL_CHARS: usize = 80;

pub struct Agent {
    driver: Arc<dyn TutorDriver>,
    messages: Arc<dyn MessageSink>,
    reactions: Arc<dyn ReactionSink>,
    schedules: Arc<dyn ScheduleSink>,
    groups: Arc<dyn GroupMutator>,
    state: Arc<dyn StateRepository>,
    config: Arc<dyn ConfigProvider>,
    skills: Arc<dyn SkillSource>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<dyn EventPublisher>,
    rate_limits: RateLimitTable,
    /// One lock per chat. Different chats progress independently; messages from
    /// the same chat keep arrival order even if inbound adapters are added later.
    chat_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        driver: Arc<dyn TutorDriver>,
        messages: Arc<dyn MessageSink>,
        reactions: Arc<dyn ReactionSink>,
        schedules: Arc<dyn ScheduleSink>,
        groups: Arc<dyn GroupMutator>,
        state: Arc<dyn StateRepository>,
        config: Arc<dyn ConfigProvider>,
        skills: Arc<dyn SkillSource>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<dyn EventPublisher>,
    ) -> Self {
        Self {
            driver,
            messages,
            reactions,
            schedules,
            groups,
            state,
            config,
            skills,
            clock,
            ids,
            events,
            rate_limits: RateLimitTable::default(),
            chat_locks: Mutex::new(HashMap::new()),
        }
    }

    fn chat_lock(&self, chat: &ChatId) -> Arc<AsyncMutex<()>> {
        let mut locks = self.chat_locks.lock().expect("chat lock mutex");
        Arc::clone(locks.entry(chat.as_str().to_owned()).or_default())
    }

    fn session_event(
        &self,
        chat: &ChatId,
        kind: SessionEventKind,
        text: impl Into<String>,
    ) -> SessionEvent {
        SessionEvent {
            id: self.ids.new_id(),
            chat: chat.clone(),
            // Adapters assign the durable sequence atomically.
            seq: 0,
            at: self.clock.now(),
            kind,
            text: text.into(),
        }
    }

    /// Student turns belong to the most recently opened dated lesson. Audit is
    /// the system of record for opening order, so older one-shot topics stay in
    /// state but cannot compete for the current subject.
    async fn active_topic(&self, topics: Vec<Topic>) -> PortResult<Option<Topic>> {
        for event in self.state.list_audit(128).await? {
            if event.kind != "lesson.opened" {
                continue;
            }
            let id = event.detail.split(" job=").next().unwrap_or_default();
            if let Some(topic) = topics.iter().find(|topic| topic.id.as_str() == id) {
                return Ok(Some(topic.clone()));
            }
        }
        Ok(None)
    }

    /// Single inbound event, end to end. Called by every inbound adapter.
    pub async fn handle(&self, inbound: Inbound) -> Result<(), AgentError> {
        let chat_lock = self.chat_lock(&inbound.chat);
        let _guard = chat_lock.lock().await;
        self.handle_serial(inbound).await
    }

    async fn handle_serial(&self, inbound: Inbound) -> Result<(), AgentError> {
        let settings = self.config.snapshot();
        settings
            .validate()
            .map_err(|err| PortError::Invalid(err.to_string()))?;

        match screen(&inbound, &settings) {
            Screening::Reject(reason) => {
                self.reject(inbound.chat.clone(), reason).await?;
                return Ok(());
            }
            Screening::NeedsReasoning => {}
        }

        if self.state.is_duplicate(&inbound.id).await? {
            tracing::debug!(id = %inbound.id, "duplicate ignored");
            return Ok(());
        }
        // Record before limiting: a redelivery cannot spend the burst budget
        // twice, and a throttled message is never retried into a send.
        self.state.mark_seen(&inbound).await?;

        self.state
            .append_turn(
                &inbound.chat,
                &ConversationTurn {
                    speaker: Speaker::Student,
                    text: inbound.text.clone(),
                    at: self.clock.now(),
                },
            )
            .await?;

        let key = format!("{}:{}", inbound.chat.as_str(), inbound.sender.as_str());
        if !self.rate_limits.allow(
            &key,
            self.clock.now(),
            settings.limits.max_messages_per_minute,
        ) {
            self.reject(inbound.chat.clone(), RejectReason::Spam)
                .await?;
            return Ok(());
        }

        let topic = self
            .active_topic(self.state.load_topics(&inbound.chat).await?)
            .await?;
        let now = self.clock.now();
        let mut session = self
            .state
            .load_session(&inbound.chat)
            .await?
            .unwrap_or_else(|| TutorSession::new(inbound.chat.clone(), now));

        // An older database may have an opened lesson but no driver session.
        // Bind the active topic once; never reconstruct a question from prose.
        if session.topic_id.as_ref() != topic.as_ref().map(|item| &item.id) {
            if let Some(item) = &topic {
                session.topic_id = Some(item.id.clone());
                session.summary = lesson_summary(item);
            } else {
                session.topic_id = None;
            }
        }

        // A configured sender may ask for a deterministic, sanitized audit. This
        // is the only group text treated as a command, and it never reaches the
        // driver. Unauthorized or malformed forms simply continue below.
        if let Some(command) = control_command(&inbound, &settings) {
            return self
                .handle_control(&inbound, command, topic.as_ref(), &session)
                .await;
        }

        let prior_question = session.open_question.clone();
        let mut pre_events = Vec::new();
        if prior_question.is_some() {
            pre_events.push(self.session_event(
                &inbound.chat,
                SessionEventKind::QuestionAnswered,
                inbound.text.clone(),
            ));
        }
        pre_events.push(self.session_event(
            &inbound.chat,
            SessionEventKind::StudentMessage,
            inbound.text.clone(),
        ));
        self.state
            .append_session_events(&inbound.chat, &pre_events)
            .await?;

        let events = self
            .state
            .session_events(&inbound.chat, SESSION_EVENTS)
            .await?;
        // Loaded from local operator files, never from the inbound message.
        let skills = self.skills.load()?;
        let request = TutorRequest {
            environment: CapabilityContext::with_capability_discovery(
                &inbound,
                &events,
                is_control_sender(&inbound, &settings),
            ),
            inbound: inbound.clone(),
            task: wa_domain::policy::classify_task(&inbound),
            topic,
            events: events.clone(),
            summary: session.summary.clone(),
            open_question: prior_question.clone(),
            skills,
            now,
            settings: settings.clone(),
        };

        let outcome = match self.driver.drive_turn(&request).await {
            Ok(outcome) => outcome,
            Err(err) => {
                let detail = bounded(err.to_string(), 500).unwrap_or_default();
                self.audit(Some(inbound.chat.clone()), "turn.failed", detail)
                    .await?;
                return Err(err.into());
            }
        };
        self.audit(
            Some(inbound.chat.clone()),
            "turn.driven",
            format!(
                "steps={} reply={} quote={} question={} reactions={} actions={}",
                outcome.steps,
                outcome.text.is_some(),
                outcome.text.is_some() && outcome.quote_current.unwrap_or(true),
                outcome.question.is_some(),
                outcome.reactions.len(),
                outcome.actions.len()
            ),
        )
        .await?;

        let (mut text, quote_current, question, reactions, actions) = self
            .finalize_outcome(&inbound, outcome, &prior_question)
            .await?;
        let mut post_events = Vec::new();
        let mut delivered = false;

        if let Some(body) = text.take() {
            let mut send_request = SendRequest::try_new(inbound.chat.clone(), body.clone())
                .map_err(|err| PortError::Invalid(err.to_string()))?;
            if quote_current {
                send_request = send_request.replying_to(&inbound);
            }
            if reply_requires_approval(&settings) {
                self.request_approval(
                    &inbound.chat,
                    RiskyAction::SendMessage {
                        chat: send_request.chat.clone(),
                        text: send_request.text.clone(),
                    },
                )
                .await?;
                self.audit(
                    Some(inbound.chat.clone()),
                    "reply.held",
                    "send_message requires approval".to_owned(),
                )
                .await?;
            } else {
                let receipt = self.messages.send(&send_request).await?;
                delivered = true;
                self.record_tutor_turn(&inbound.chat, &body).await?;
                if let Some(record) = &question {
                    post_events.push(self.session_event(
                        &inbound.chat,
                        SessionEventKind::QuestionAsked,
                        record.text.clone(),
                    ));
                }
                self.audit(
                    Some(inbound.chat.clone()),
                    "send",
                    format!("job={}", receipt.job),
                )
                .await?;
            }
        }

        if question.is_some() && !delivered {
            // A question must never be stored unless it was actually delivered.
            self.audit(
                Some(inbound.chat.clone()),
                "question.dropped",
                "question without a delivered reply".to_owned(),
            )
            .await?;
        }
        if !reply_requires_approval(&settings) {
            session.open_question = if delivered { question } else { None };
        }

        let reaction_events = self.take_reactions(&inbound, reactions).await?;
        post_events.extend(reaction_events);

        let action_events = self.take_actions(&inbound, &mut session, actions).await;
        post_events.extend(action_events);

        let compaction_events = self.maybe_compact(&mut session, &events).await?;
        post_events.extend(compaction_events);
        self.state
            .append_session_events(&inbound.chat, &post_events)
            .await?;
        session.updated_at = self.clock.now();
        self.state.save_session(&session).await?;
        Ok(())
    }

    /// Deterministic chat control path. The model never sees the command and
    /// cannot add, retarget, or suppress any part of the reply.
    async fn handle_control(
        &self,
        inbound: &Inbound,
        command: ControlCommand,
        topic: Option<&Topic>,
        session: &TutorSession,
    ) -> Result<(), AgentError> {
        let (body, kind, detail) = match command {
            ControlCommand::Audit { limit } => {
                let audit = self.state.list_audit(limit).await?;
                let body = bounded(audit_report(limit, topic, session, &audit), MAX_REPLY_CHARS)
                    .ok_or_else(|| {
                        PortError::Invalid("audit report produced empty text".to_owned())
                    })?;
                let detail = format!("limit={limit} chars={}", body.chars().count());
                (body, "control.audit", detail)
            }
            ControlCommand::Tools => {
                let body = bounded(tool_report(), MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("tool report empty".to_owned()))?;
                let detail = format!("chars={}", body.chars().count());
                (body, "control.tools", detail)
            }
        };
        self.deliver_control_reply(inbound, body, kind, detail, session)
            .await
    }

    /// Every control reply shares the same binding and recording rules. The
    /// command only chooses the body; it never chooses a destination or target.
    async fn deliver_control_reply(
        &self,
        inbound: &Inbound,
        body: String,
        kind: &str,
        detail: String,
        session: &TutorSession,
    ) -> Result<(), AgentError> {
        let chat = &inbound.chat;
        self.state
            .append_session_events(
                chat,
                &[
                    self.session_event(
                        chat,
                        SessionEventKind::StudentMessage,
                        inbound.text.clone(),
                    ),
                ],
            )
            .await?;

        let mut request = SendRequest::try_new(chat.clone(), body.clone())
            .map_err(|err| PortError::Invalid(err.to_string()))?;
        request = request.replying_to(inbound);
        let receipt = self.messages.send(&request).await?;
        self.audit(Some(chat.clone()), "send", format!("job={}", receipt.job))
            .await?;
        self.record_tutor_turn(chat, &body).await?;
        self.audit(Some(chat.clone()), kind, detail).await?;

        let mut saved = session.clone();
        saved.updated_at = self.clock.now();
        self.state.save_session(&saved).await?;
        Ok(())
    }

    /// Validate and normalize one turn outcome. All identifiers remain bound to
    /// the verified inbound chat/message by the use case.
    async fn finalize_outcome(
        &self,
        inbound: &Inbound,
        mut outcome: TurnOutcome,
        prior_question: &Option<QuestionRecord>,
    ) -> Result<
        (
            Option<String>,
            bool,
            Option<QuestionRecord>,
            Vec<ReactionIntent>,
            Vec<RequestedAction>,
        ),
        AgentError,
    > {
        let actions = std::mem::take(&mut outcome.actions);
        let reactions = std::mem::take(&mut outcome.reactions);
        let quote_current = outcome.quote_current.unwrap_or(true);
        let mut text = outcome
            .text
            .take()
            .and_then(|value| bounded(value, MAX_REPLY_CHARS));
        let mut question = None;
        if let Some(requested) = outcome.question {
            let body = bounded(requested.text, MAX_REPLY_CHARS)
                .ok_or_else(|| PortError::Invalid("ask_question produced empty text".to_owned()))?;
            let fingerprint: QuestionFingerprint = question_fingerprint(&body);
            if prior_question
                .as_ref()
                .is_some_and(|prior| questions_are_similar(&prior.fingerprint, &fingerprint))
            {
                self.audit(
                    Some(inbound.chat.clone()),
                    "question.rejected_duplicate",
                    body.clone(),
                )
                .await?;
                return Err(
                    PortError::Invalid("driver repeated the open question".to_owned()).into(),
                );
            }
            if !text.as_deref().is_some_and(|value| value.contains(&body)) {
                text = Some(match text {
                    Some(existing) => format!("{existing}\n\n{body}"),
                    None => body.clone(),
                });
            }
            question = Some(QuestionRecord {
                text: body,
                fingerprint,
                asked_at: self.clock.now(),
            });
        }
        Ok((text, quote_current, question, reactions, actions))
    }

    /// Send at most one trusted reaction. The target handle is checked here;
    /// no model-supplied identifier can reach the bridge.
    async fn take_reactions(
        &self,
        inbound: &Inbound,
        reactions: Vec<ReactionIntent>,
    ) -> Result<Vec<SessionEvent>, AgentError> {
        let Some(reaction) = reactions.into_iter().next() else {
            return Ok(Vec::new());
        };
        match reaction.target {
            TargetHandle::Current => {}
            other => {
                return Err(PortError::Invalid(format!(
                    "unsupported reaction target: {:?}",
                    other
                ))
                .into());
            }
        }
        let emoji = reaction.emoji.trim();
        if !REACTION_EMOJI_ALLOWLIST.contains(&emoji) {
            return Err(PortError::Invalid("reaction emoji is not allowed".to_owned()).into());
        }
        self.reactions
            .react(&ReactionRequest {
                chat: inbound.chat.clone(),
                target: inbound.id.clone(),
                sender: Some(inbound.sender.clone()),
                target_is_from_me: inbound.flags.from_me,
                emoji: emoji.to_owned(),
            })
            .await?;
        self.audit(
            Some(inbound.chat.clone()),
            "reaction.sent",
            format!("emoji={emoji} target=current"),
        )
        .await?;
        Ok(vec![self.session_event(
            &inbound.chat,
            SessionEventKind::ReactionSent,
            format!("reacted {emoji} to the current message"),
        )])
    }

    /// Execute non-message actions requested by the driver. The driver only
    /// names intent; chat, message and approvals are bound here.
    async fn take_actions(
        &self,
        inbound: &Inbound,
        session: &mut TutorSession,
        actions: Vec<RequestedAction>,
    ) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        for action in actions {
            match action {
                RequestedAction::MarkTopicComplete => {
                    if let Some(id) = session.topic_id.take() {
                        if let Err(err) = self
                            .state
                            .advance_topic(&id, self.clock.now(), TopicStatus::Done)
                            .await
                        {
                            tracing::warn!(%err, topic = %id, "topic completion failed");
                        } else {
                            events.push(self.session_event(
                                &inbound.chat,
                                SessionEventKind::TopicCompleted,
                                id.as_str(),
                            ));
                        }
                    }
                }
                RequestedAction::RequestModeration { action } => {
                    events.push(self.session_event(
                        &inbound.chat,
                        SessionEventKind::ModerationRequested,
                        format!("{action:?}"),
                    ));
                    match action {
                        ModAction::Revoke => {
                            if let Err(err) = self
                                .request_approval(
                                    &inbound.chat,
                                    RiskyAction::Revoke {
                                        chat: inbound.chat.clone(),
                                        message: inbound.id.clone(),
                                    },
                                )
                                .await
                            {
                                tracing::warn!(%err, "moderation approval request failed");
                            }
                        }
                        ModAction::Remove => {
                            if let Err(err) = self
                                .request_approval(
                                    &inbound.chat,
                                    RiskyAction::Remove {
                                        chat: inbound.chat.clone(),
                                        sender: inbound.sender.clone(),
                                    },
                                )
                                .await
                            {
                                tracing::warn!(%err, "moderation approval request failed");
                            }
                        }
                        ModAction::Warn => {
                            let warning = "Please keep the group on topic.";
                            let request = match SendRequest::try_new(inbound.chat.clone(), warning)
                            {
                                Ok(request) => request.replying_to(inbound),
                                Err(err) => {
                                    tracing::warn!(%err, "warning request invalid");
                                    continue;
                                }
                            };
                            if let Err(err) = self.messages.send(&request).await {
                                tracing::warn!(%err, "warning send failed");
                                continue;
                            }
                            if let Err(err) = self.record_tutor_turn(&inbound.chat, warning).await {
                                tracing::warn!(%err, "warning history write failed");
                            }
                        }
                        _ => {
                            tracing::warn!(action = ?action, "unsupported moderation action ignored");
                        }
                    }
                }
                _ => {
                    tracing::warn!("unknown driver action ignored");
                }
            }
        }
        events
    }

    async fn reject(&self, chat: ChatId, reason: RejectReason) -> Result<(), AgentError> {
        self.audit(Some(chat), "screen.reject", format!("{reason:?}"))
            .await
    }

    /// Only messages this account actually delivered are recorded as tutor
    /// turns. A held approval is not history until it is executed.
    async fn record_tutor_turn(&self, chat: &ChatId, text: &str) -> Result<(), AgentError> {
        self.state
            .append_turn(
                chat,
                &ConversationTurn {
                    speaker: Speaker::Tutor,
                    text: text.to_owned(),
                    at: self.clock.now(),
                },
            )
            .await?;
        self.state
            .append_session_events(
                chat,
                &[self.session_event(chat, SessionEventKind::TutorMessage, text)],
            )
            .await?;
        Ok(())
    }

    async fn request_approval(&self, chat: &ChatId, action: RiskyAction) -> Result<(), AgentError> {
        let action = bind_risky_action(action, chat);
        let id = self.ids.new_id();
        let approval = ApprovalRequest {
            id: id.clone(),
            fingerprint: approval_fingerprint(&action),
            action,
            status: wa_domain::model::ApprovalStatus::Pending,
            requested_at: self.clock.now(),
        };
        self.state.save_approval(&approval).await?;
        self.audit(None, "approval.requested", id).await?;
        Ok(())
    }

    /// Runs only after a fingerprint-bound, atomically consumed approval.
    async fn execute_approval(&self, approval: &ApprovalRequest) -> Result<(), AgentError> {
        match &approval.action {
            RiskyAction::Revoke { chat, message } => self.groups.revoke(chat, message).await?,
            RiskyAction::Remove { chat, sender } => {
                self.groups
                    .remove(
                        chat,
                        &Participant {
                            id: sender.clone(),
                            role: Role::Member,
                        },
                    )
                    .await?;
            }
            RiskyAction::ChangeMembership { chat } => {
                return Err(
                    PortError::Invalid(format!("unsupported approval action in {chat}")).into(),
                );
            }
            RiskyAction::SendMessage { chat, text } => {
                let request = SendRequest::try_new(chat.clone(), text.clone())
                    .map_err(|err| PortError::Invalid(err.to_string()))?;
                self.messages.send(&request).await?;
                self.record_tutor_turn(chat, text).await?;
            }
            RiskyAction::ScheduleMessage { chat, text, at } => {
                let request = SendRequest::try_new(chat.clone(), text.clone())
                    .map_err(|err| PortError::Invalid(err.to_string()))?;
                self.schedules.send_at(&request, *at).await?;
            }
            other => {
                return Err(
                    PortError::Invalid(format!("unknown approval action: {other:?}")).into(),
                );
            }
        }
        self.audit(
            Some(approval.action.chat().clone()),
            "approval.executed",
            approval.id.clone(),
        )
        .await?;
        Ok(())
    }

    async fn audit(
        &self,
        chat: Option<ChatId>,
        kind: &str,
        detail: String,
    ) -> Result<(), AgentError> {
        let event = AuditEvent {
            id: self.ids.new_id(),
            at: self.clock.now(),
            chat: chat.clone(),
            kind: kind.to_owned(),
            detail: detail.clone(),
        };
        self.state.append_audit(&event).await?;
        self.events.publish(RuntimeEvent {
            kind: kind.to_owned(),
            chat,
            detail,
        });
        Ok(())
    }

    async fn maybe_compact(
        &self,
        session: &mut TutorSession,
        events: &[SessionEvent],
    ) -> Result<Vec<SessionEvent>, AgentError> {
        if events.len() < COMPACTION_EVENTS {
            return Ok(Vec::new());
        }
        let summary = self.driver.compact(&session.summary, events).await?;
        session.summary = SessionSummary::new(
            bounded(summary.as_str().to_owned(), MAX_SUMMARY_CHARS).unwrap_or_default(),
        );
        self.state
            .trim_session_events(&session.chat, COMPACTION_KEEP)
            .await?;
        Ok(vec![self.session_event(
            &session.chat,
            SessionEventKind::Compacted,
            format!("kept {COMPACTION_KEEP} recent events"),
        )])
    }
}

/// Build a bounded, deterministic audit reply. Only internally generated
/// metrics and sanitized kind names are used; raw audit detail, message ids,
/// chat ids, job ids, and student text are deliberately excluded.
fn audit_report(
    limit: usize,
    topic: Option<&Topic>,
    session: &TutorSession,
    audit: &[AuditEvent],
) -> String {
    let mut counts = BTreeMap::<String, usize>::new();
    for event in audit {
        *counts.entry(safe_kind(&event.kind)).or_insert(0) += 1;
    }
    let count = |kind: &str| counts.get(kind).copied().unwrap_or(0);
    let facts = [
        "turn.driven",
        "turn.failed",
        "send",
        "reaction.sent",
        "approval.requested",
        "control.audit",
    ]
    .iter()
    .map(|kind| format!("{kind}={}", count(kind)))
    .collect::<Vec<_>>()
    .join(" ");
    let recent = if audit.is_empty() {
        "none".to_owned()
    } else {
        audit
            .iter()
            .take(limit)
            .map(|event| safe_kind(&event.kind))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let last_turn = audit
        .iter()
        .find(|event| event.kind == "turn.driven")
        .and_then(|event| safe_turn_detail(&event.detail))
        .unwrap_or_else(|| "none".to_owned());
    let lesson = topic.map_or_else(|| "none".to_owned(), |item| safe_label(&item.title));
    let open_question = if session.open_question.is_some() {
        "yes"
    } else {
        "no"
    };
    let recommendation = if count("turn.failed") > 0 {
        "Recommendation: a turn failed in this window; ask an operator to check the logs."
    } else if count("approval.requested") > 0 {
        "Recommendation: an action is waiting on operator approval; nothing destructive ran."
    } else if session.open_question.is_some() {
        "Recommendation: answer the open question; I will not open a second one."
    } else {
        "Recommendation: no action needed; keep studying or ask me to use a capability below."
    };

    format!(
        "AUDIT — deterministic status\n\
         Lesson: {lesson} | open question: {open_question}\n\
         Window: {} rows of {limit} | {facts}\n\
         Last turn: {last_turn}\n\
         Recent kinds: {recent}\n\
         {recommendation}\n\
         Capabilities: quote/reply to your current message; one reaction from 👍 🙂 ❤️ 🎉 🤔 👏; \
         bounded web research; one tracked question; topic completion; moderation request.\n\
         Try saying: \"reply to my last message with ...\"; \"react 👍 to my last message\"; \
         \"search the web for ...\"; \"ask me ...\".\n\
         Boundary: replies and reactions use the current message only; older messages cannot be targeted by id.\n\
         Needs approval: revoke, remove, membership changes, scheduled sends.\n\
         Never allowed: raw ids, edit/delete, unlink/pairing, pin/mute/archive, status, polls, locations, contacts.",
        audit.len()
    )
}

/// Deterministic tool catalog for the configured operator. The model receives
/// the same catalog in trusted context, so follow-up conversation cannot invent
/// a tool or a permission.
fn tool_report() -> String {
    let mut lines = vec![
        "TOOLS — trusted capability catalog".to_owned(),
        "Model tools:".to_owned(),
    ];
    for tool in tool_catalog() {
        lines.push(format_tool(&tool));
    }
    lines.push("Operator commands:".to_owned());
    for command in operator_commands() {
        lines.push(format!("- {command}"));
    }
    lines.extend(
        [
            "You can ask me about these tools in normal chat; I answer from this trusted catalog.",
            "Research: ask for current facts and I may use web_search/fetch_url when useful.",
            "Boundary: no shell or arbitrary local commands from WhatsApp; use SSH/admin locally.",
            "Boundary: no raw ids, target selection, approvals, permissions, edits/deletes, unlink/pairing, pin/mute/archive, status, polls, locations, or contacts.",
        ]
        .iter()
        .map(|line| (*line).to_owned()),
    );
    lines.join("\n")
}

fn format_tool(tool: &ToolCatalogEntry) -> String {
    format!(
        "- {} — {}\n  args: {}\n  try: \"{}\"",
        tool.name, tool.purpose, tool.arguments, tool.example
    )
}

fn safe_kind(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '?'
            }
        })
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

fn safe_label(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(AUDIT_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        "unnamed".to_owned()
    } else {
        cleaned
    }
}

/// Only the exact fields written by the `turn.driven` audit line survive. This
/// prevents a corrupt or hostile detail string from leaking an id into chat.
fn safe_turn_detail(detail: &str) -> Option<String> {
    let mut fields = Vec::new();
    for token in detail.split_whitespace() {
        let (key, value) = token.split_once('=')?;
        if !matches!(
            key,
            "steps" | "reply" | "quote" | "question" | "reactions" | "actions"
        ) || value.is_empty()
            || value.len() > 8
            || !value.chars().all(|ch| ch.is_ascii_alphanumeric())
        {
            return None;
        }
        fields.push(format!("{key}={value}"));
    }
    (!fields.is_empty()).then(|| fields.join(" "))
}

fn bounded(text: impl Into<String>, max: usize) -> Option<String> {
    let value = text.into();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max).collect())
}

/// A summary names the subject without replaying the operator's imperative
/// brief. Replaying "open a tutorial" on a student turn makes the driver restart
/// the lesson instead of answering the actual message.
fn lesson_summary(topic: &Topic) -> SessionSummary {
    SessionSummary::new(format!(
        "Current lesson: {}. Continue naturally from the session events.",
        topic.title
    ))
}

#[async_trait]
impl LessonWriter for Agent {
    async fn open_topic(&self, topic: &Topic) -> PortResult<bool> {
        let settings = self.config.snapshot();
        settings
            .validate()
            .map_err(|err| PortError::Invalid(err.to_string()))?;
        if !is_chat_allowed(&topic.chat, &settings) {
            self.audit(
                Some(topic.chat.clone()),
                "lesson.blocked",
                format!("{}: chat is not in allowed_chats", topic.id),
            )
            .await
            .map_err(port_error)?;
            return Ok(false);
        }

        // Serialize lesson opening with inbound handling for the same chat, so
        // a student message cannot race the opening tutorial.
        let chat_lock = self.chat_lock(&topic.chat);
        let _guard = chat_lock.lock().await;

        let skills = self.skills.load()?;
        let context = LessonContext {
            topic: topic.clone(),
            skills,
            now: self.clock.now(),
            settings,
        };
        let text = self.driver.compose_lesson(&context).await?;
        let text = bounded(text, MAX_LESSON_CHARS).ok_or_else(|| {
            PortError::Invalid(format!("lesson {} produced empty text", topic.id))
        })?;
        let request = SendRequest::try_new(topic.chat.clone(), text.clone())
            .map_err(|err| PortError::Invalid(err.to_string()))?;
        let receipt = self.messages.send(&request).await?;
        self.record_tutor_turn(&topic.chat, &text)
            .await
            .map_err(port_error)?;

        let now = self.clock.now();
        let mut session = self
            .state
            .load_session(&topic.chat)
            .await?
            .unwrap_or_else(|| TutorSession::new(topic.chat.clone(), now));
        session.topic_id = Some(topic.id.clone());
        session.summary = lesson_summary(topic);
        session.open_question = None;
        session.updated_at = now;
        let opened = self.session_event(
            &topic.chat,
            SessionEventKind::TopicOpened,
            format!("{}: {}", topic.id, topic.title),
        );
        self.state
            .append_session_events(&topic.chat, &[opened])
            .await?;
        self.state.save_session(&session).await?;

        self.audit(
            Some(topic.chat.clone()),
            "lesson.opened",
            format!("{} job={}", topic.id, receipt.job),
        )
        .await
        .map_err(port_error)?;
        Ok(true)
    }
}

#[async_trait]
impl ApprovalPort for Agent {
    async fn pending(&self) -> PortResult<Vec<ApprovalRequest>> {
        self.state.list_approvals().await
    }

    async fn approve(&self, id: &str, fingerprint: &str) -> PortResult<()> {
        let approval = self
            .state
            .consume_approval(id, fingerprint)
            .await?
            .ok_or_else(|| {
                PortError::Invalid(
                    "approval not found, already resolved, or fingerprint mismatch".to_owned(),
                )
            })?;
        if let Err(err) = self.execute_approval(&approval).await {
            // The approval is already consumed; record the failed attempt so an
            // operator can see that the action did not run and must be re-requested.
            self.audit(
                Some(approval.action.chat().clone()),
                "approval.failed",
                format!("{}: {err}", approval.id),
            )
            .await
            .map_err(port_error)?;
            return Err(port_error(err));
        }
        Ok(())
    }

    async fn deny(&self, id: &str, fingerprint: &str) -> PortResult<()> {
        let approval = self
            .state
            .deny_approval(id, fingerprint)
            .await?
            .ok_or_else(|| {
                PortError::Invalid(
                    "approval not found, already resolved, or fingerprint mismatch".to_owned(),
                )
            })?;
        self.audit(
            Some(approval.action.chat().clone()),
            "approval.denied",
            approval.id,
        )
        .await
        .map_err(port_error)
    }
}

fn port_error(err: AgentError) -> PortError {
    match err {
        AgentError::Port(err) => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_text_trims_and_caps_without_panicking() {
        assert_eq!(bounded("  hello  ", 10).as_deref(), Some("hello"));
        assert_eq!(bounded("abcdef", 3).as_deref(), Some("abc"));
        assert_eq!(bounded("   ", 10), None);
    }

    #[test]
    fn question_fingerprint_is_order_insensitive() {
        let left = question_fingerprint("What is Newton's second law?");
        let right = question_fingerprint("Newton's second law is what?");
        assert!(questions_are_similar(&left, &right));
    }

    #[test]
    fn lesson_summary_does_not_replay_the_imperative_brief() {
        let topic = Topic {
            id: wa_domain::model::SkillId::try_new("newton").expect("valid"),
            chat: ChatId::try_new("group@g.us").expect("valid"),
            title: "Newton's Laws".to_owned(),
            body: "Open a fresh tutorial. End with exactly one question.".to_owned(),
            cadence: wa_domain::model::Cadence::Seconds(86_400),
            next_due: wa_domain::model::Timestamp::from_secs(0),
            status: TopicStatus::Done,
            one_shot: true,
        };
        let summary = lesson_summary(&topic);
        assert!(summary.as_str().contains("Newton's Laws"));
        assert!(!summary.as_str().contains("Open a fresh tutorial"));
        assert!(!summary.as_str().contains("exactly one question"));
    }
}
