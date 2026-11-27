//! The use-case orchestrator / driver host.
//!
//! It knows only domain ports. The model adapter drives one bounded turn and
//! returns intent; this module owns every side effect, binding all identifiers
//! to verified inbound state. There are no phases or question cursors here;
//! only the explicit command grammar and one narrow operator-initiated search
//! intent are parsed before the model runs.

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
    ResearchCommand, RiskyAction, Role, RuntimeEvent, SendRequest, SessionEvent, SessionEventKind,
    SessionSummary, Speaker, TargetHandle, ToolCatalogEntry, Topic, TopicStatus, TurnOutcome,
    TutorRequest, TutorSession, operator_commands, tool_catalog,
};
use wa_domain::policy::{
    CHAT_SEARCH_MAX_RESULTS, CHAT_TOOL_ARG_MAX_CHARS, ControlCommand, OperatorToolIntent,
    Screening, approval_fingerprint, bind_risky_action, control_command, is_chat_allowed,
    is_control_sender, operator_tool_intent, question_fingerprint, questions_are_similar,
    reply_requires_approval, screen,
};
use wa_domain::ports::{
    ApprovalPort, Clock, ConfigProvider, EventPublisher, GroupMutator, IdGen, LessonWriter,
    MessageSink, ReactionSink, ScheduleSink, SkillSource, StateRepository, TutorDriver,
};
use wa_domain::presentation::whatsapp_text;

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

/// One bounded result from an operator control command. It carries only content
/// and safe intent; the use case still binds chat, target, question, and audit
/// identity from the verified inbound message.
struct ControlResult {
    body: Option<String>,
    question: Option<QuestionRecord>,
    events: Vec<SessionEvent>,
    kind: &'static str,
    detail: String,
}

impl ControlResult {
    fn new(kind: &'static str, detail: String) -> Self {
        Self {
            body: None,
            question: None,
            events: Vec::new(),
            kind,
            detail,
        }
    }

    fn with_body(mut self, body: String) -> Self {
        self.body = Some(body);
        self
    }

    fn with_question(mut self, question: QuestionRecord) -> Self {
        self.question = Some(question);
        self
    }

    fn with_events(mut self, events: Vec<SessionEvent>) -> Self {
        self.events = events;
        self
    }
}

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

        // A configured sender may issue deterministic status or tool commands.
        // They never reach the model; payloads remain content only and all
        // identifiers are bound from this verified inbound message. Unauthorized
        // or malformed forms simply continue below as ordinary chat.
        if let Some(command) = control_command(&inbound, &settings) {
            return self
                .handle_control(&inbound, command, topic.as_ref(), &mut session)
                .await;
        }

        // The operator can ask for a search in ordinary words. This is a
        // control-plane intent, not group text becoming a command: only the
        // configured sender reaches it, and all targets stay bound here.
        let prior_events = self
            .state
            .session_events(&inbound.chat, SESSION_EVENTS)
            .await?;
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
        let search_query = operator_tool_intent(&inbound, &settings)
            .map(|intent| match intent {
                OperatorToolIntent::Search { query } => with_topic_context(query, topic.as_ref()),
            })
            .or_else(|| {
                (is_control_sender(&inbound, &settings) && is_search_confirmation(&inbound.text))
                    .then(|| confirmation_search_query(&prior_events, topic.as_ref()))
                    .flatten()
            });
        if let Some(query) = search_query {
            let (summary, detail) = self
                .run_operator_search(&query, Some(&inbound.chat), "operator.search.failed")
                .await?;
            pre_events.push(self.session_event(
                &inbound.chat,
                SessionEventKind::ToolResult,
                format!("web_search({query}) -> {summary}"),
            ));
            self.audit(Some(inbound.chat.clone()), "operator.search", detail)
                .await?;
        }
        self.state
            .append_session_events(&inbound.chat, &pre_events)
            .await?;

        let events = self
            .state
            .session_events(&inbound.chat, SESSION_EVENTS)
            .await?;
        // Loaded from local operator files, never from the inbound message.
        let skills = self.skills.load()?;
        let research_digest = session
            .lesson_research
            .as_ref()
            .filter(|bundle| {
                topic
                    .as_ref()
                    .is_some_and(|current| bundle.topic_id == current.id)
            })
            .map(|bundle| bundle.digest.clone())
            .and_then(clean_research_digest);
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
            research_digest,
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

    /// Executes one operator search and reduces it to a bounded, readable
    /// report. Raw provider JSON never reaches WhatsApp or the next prompt.
    async fn run_operator_search(
        &self,
        query: &str,
        audit_chat: Option<&ChatId>,
        failure_kind: &str,
    ) -> Result<(String, String), AgentError> {
        match self
            .driver
            .run_research(ResearchCommand::WebSearch {
                query: query.to_owned(),
                max_results: CHAT_SEARCH_MAX_RESULTS,
            })
            .await
        {
            Ok(raw) => {
                let report = compact_search_report(query, &raw);
                let detail = format!(
                    "query_chars={} chars={}",
                    query.chars().count(),
                    report.chars().count()
                );
                Ok((report, detail))
            }
            Err(err) => {
                self.audit(
                    audit_chat.cloned(),
                    failure_kind,
                    bounded(err.to_string(), 300).unwrap_or_default(),
                )
                .await?;
                let report = format!("Web research is unavailable right now for \"{query}\".");
                let detail = format!(
                    "query_chars={} chars={}",
                    query.chars().count(),
                    report.len()
                );
                Ok((report, detail))
            }
        }
    }

    /// Deterministic operator control path. The model never sees the command
    /// and cannot add, retarget, or suppress any part of the result. Tool
    /// payloads are content only; every identifier is bound here.
    async fn handle_control(
        &self,
        inbound: &Inbound,
        command: ControlCommand,
        topic: Option<&Topic>,
        session: &mut TutorSession,
    ) -> Result<(), AgentError> {
        let result = match command {
            ControlCommand::Audit { limit } => {
                let audit = self.state.list_audit(limit).await?;
                let report = audit_report(limit, topic, session, &audit);
                let body = present(report, MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("audit report produced empty text".into()))?;
                let detail = format!("limit={limit} chars={}", body.chars().count());
                ControlResult::new("control.audit", detail).with_body(body)
            }
            ControlCommand::Tools => {
                let body = present(tool_report(), MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("tool report empty".into()))?;
                let detail = format!("chars={}", body.chars().count());
                ControlResult::new("control.tools", detail).with_body(body)
            }
            ControlCommand::Reply { text } => {
                let body = present(text, MAX_REPLY_CHARS).ok_or_else(|| {
                    PortError::Invalid("reply command produced empty text".into())
                })?;
                let detail = format!("chars={}", body.chars().count());
                ControlResult::new("control.reply", detail).with_body(body)
            }
            ControlCommand::React { emoji } => {
                let events = self
                    .take_reactions(
                        inbound,
                        vec![ReactionIntent {
                            emoji: emoji.clone(),
                            target: TargetHandle::Current,
                        }],
                    )
                    .await?;
                ControlResult::new("control.react", format!("emoji={emoji}")).with_events(events)
            }
            ControlCommand::Search { query } => {
                let (report, detail) = self
                    .run_operator_search(&query, Some(&inbound.chat), "control.search.failed")
                    .await?;
                let body = present(report, MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("search reply empty".into()))?;
                ControlResult::new("control.search", detail).with_body(body)
            }
            ControlCommand::Fetch { url } => {
                let result = match self
                    .driver
                    .run_research(ResearchCommand::FetchUrl { url: url.clone() })
                    .await
                {
                    Ok(value) => value,
                    Err(err) => {
                        self.audit(
                            Some(inbound.chat.clone()),
                            "control.fetch.failed",
                            bounded(err.to_string(), 300).unwrap_or_default(),
                        )
                        .await?;
                        "That page could not be fetched safely.".to_owned()
                    }
                };
                let body = present(compact_fetch_report(&url, &result), MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("fetch reply empty".into()))?;
                let detail = format!(
                    "url_chars={} chars={}",
                    url.chars().count(),
                    body.chars().count()
                );
                ControlResult::new("control.fetch", detail).with_body(body)
            }
            ControlCommand::Ask { question } => {
                let body = present(question, MAX_REPLY_CHARS)
                    .ok_or_else(|| PortError::Invalid("ask command produced empty text".into()))?;
                let fingerprint = question_fingerprint(&body);
                if session
                    .open_question
                    .as_ref()
                    .is_some_and(|prior| questions_are_similar(&prior.fingerprint, &fingerprint))
                {
                    self.audit(
                        Some(inbound.chat.clone()),
                        "question.rejected_duplicate",
                        body.clone(),
                    )
                    .await?;
                    let note = "That question is already open; answer it or ask something new.";
                    return self
                        .deliver_control_result(
                            inbound,
                            session,
                            ControlResult::new("control.ask", "duplicate".to_owned())
                                .with_body(note.to_owned()),
                        )
                        .await;
                }
                let record = QuestionRecord {
                    text: body.clone(),
                    fingerprint,
                    asked_at: self.clock.now(),
                };
                let detail = format!("chars={}", body.chars().count());
                ControlResult::new("control.ask", detail)
                    .with_body(body)
                    .with_question(record)
            }
            ControlCommand::Complete => {
                let events = self
                    .take_actions(inbound, session, vec![RequestedAction::MarkTopicComplete])
                    .await;
                let body = if events
                    .iter()
                    .any(|event| event.kind == SessionEventKind::TopicCompleted)
                {
                    "Marked the current lesson complete."
                } else {
                    "No active lesson to mark complete."
                };
                ControlResult::new("control.complete", "topic_completion".to_owned())
                    .with_body(body.to_owned())
                    .with_events(events)
            }
            ControlCommand::Moderate { action } => {
                let events = self
                    .take_actions(
                        inbound,
                        session,
                        vec![RequestedAction::RequestModeration { action }],
                    )
                    .await;
                let body = match action {
                    ModAction::Warn => None,
                    ModAction::Revoke | ModAction::Remove => {
                        Some("Approval requested for that moderation action.".to_owned())
                    }
                    _ => Some("That moderation action is not supported.".to_owned()),
                };
                let result = ControlResult::new("control.moderation", format!("action={action:?}"))
                    .with_events(events);
                if let Some(body) = body {
                    result.with_body(body)
                } else {
                    result
                }
            }
        };
        self.deliver_control_result(inbound, session, result).await
    }

    /// Shared binding and recording rules for every control result. A command
    /// chooses content and safe intent only; it never chooses a destination, a
    /// target, an approval id, or a permission.
    async fn deliver_control_result(
        &self,
        inbound: &Inbound,
        session: &mut TutorSession,
        result: ControlResult,
    ) -> Result<(), AgentError> {
        let ControlResult {
            body,
            question,
            events,
            kind,
            detail,
        } = result;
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

        let mut delivered = false;
        if let Some(text) = body {
            let mut request = SendRequest::try_new(chat.clone(), text.clone())
                .map_err(|err| PortError::Invalid(err.to_string()))?;
            request = request.replying_to(inbound);
            let receipt = self.messages.send(&request).await?;
            delivered = true;
            self.audit(Some(chat.clone()), "send", format!("job={}", receipt.job))
                .await?;
            self.record_tutor_turn(chat, &text).await?;
            if let Some(record) = &question {
                self.state
                    .append_session_events(
                        chat,
                        &[self.session_event(
                            chat,
                            SessionEventKind::QuestionAsked,
                            record.text.clone(),
                        )],
                    )
                    .await?;
            }
        } else if question.is_some() {
            self.audit(
                Some(chat.clone()),
                "question.dropped",
                "question without a delivered reply".to_owned(),
            )
            .await?;
        }

        if delivered {
            session.open_question = question;
        }
        if !events.is_empty() {
            self.state.append_session_events(chat, &events).await?;
        }
        self.audit(Some(chat.clone()), kind, detail).await?;
        session.updated_at = self.clock.now();
        self.state.save_session(session).await?;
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
            .and_then(|value| present(value, MAX_REPLY_CHARS));
        let mut question = None;
        if let Some(requested) = outcome.question {
            let body = present(requested.text, MAX_REPLY_CHARS)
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
                let rendered = present(text.clone(), MAX_REPLY_CHARS).ok_or_else(|| {
                    PortError::Invalid("approved message produced empty text".into())
                })?;
                let request = SendRequest::try_new(chat.clone(), rendered.clone())
                    .map_err(|err| PortError::Invalid(err.to_string()))?;
                self.messages.send(&request).await?;
                self.record_tutor_turn(chat, &rendered).await?;
            }
            RiskyAction::ScheduleMessage { chat, text, at } => {
                let rendered = present(text.clone(), MAX_REPLY_CHARS).ok_or_else(|| {
                    PortError::Invalid("scheduled message produced empty text".into())
                })?;
                let request = SendRequest::try_new(chat.clone(), rendered)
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
        "lesson.research",
        "lesson.research.failed",
        "send",
        "reaction.sent",
        "approval.requested",
        "control.audit",
        "control.tools",
        "control.reply",
        "control.react",
        "control.search",
        "control.fetch",
        "control.ask",
        "control.complete",
        "control.moderation",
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
        "*AUDIT* — deterministic status\n\
         *Lesson*: {lesson} | *Open question*: {open_question}\n\
         *Window*: {} rows of {limit}\n\
         {facts}\n\
         *Last turn*: {last_turn}\n\
         *Recent kinds*: {recent}\n\
         {recommendation}\n\
         *Capabilities*: quote/reply to your current message; one reaction from 👍 🙂 ❤️ 🎉 🤔 👏; \
         bounded web research; one tracked question; topic completion; moderation request.\n\
         *Try saying*: \"reply to my last message with ...\"; \"react 👍 to my last message\"; \
         \"search the web for ...\"; \"ask me ...\".\n\
         _Boundary_: replies and reactions use the current message only; older messages cannot be targeted by id.\n\
         _Needs approval_: revoke, remove, membership changes, scheduled sends.\n\
         _Never allowed_: raw ids, edit/delete, unlink/pairing, pin/mute/archive, status, polls, locations, contacts.",
        audit.len()
    )
}

/// Deterministic tool catalog for the configured operator. The model receives
/// the same catalog in trusted context, so follow-up conversation cannot invent
/// a tool or a permission.
fn tool_report() -> String {
    let mut lines = vec![
        "*TOOLS* — trusted capability catalog".to_owned(),
        "*Model tools*".to_owned(),
    ];
    for tool in tool_catalog() {
        lines.push(format_tool(&tool));
    }
    lines.push("*Operator commands*".to_owned());
    for command in operator_commands() {
        lines.push(format!("- {command}"));
    }
    lines.extend(
        [
            "You can ask me about these tools in normal chat; I answer from this trusted catalog.",
            "Execution: ask in ordinary words or use an exact command below; the safe tool runs now.",
            "The configured operator's natural requests to reply, react, search, fetch, ask, complete, or moderate are trusted intent; all targets stay bound to the current message.",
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

/// Present and bound every string that can leave this process for WhatsApp.
/// The domain is pure; this use-case boundary owns the channel rendering rule
/// so no driver, control command, lesson, or approval can bypass it.
fn present(text: impl Into<String>, max: usize) -> Option<String> {
    let rendered = whatsapp_text(&text.into());
    bounded(rendered, max)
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
        let mut context = LessonContext {
            topic: topic.clone(),
            skills,
            research_digest: None,
            now: self.clock.now(),
            settings,
        };
        // Prepare trusted evidence before the opening is written. A research
        // failure must not stop the lesson: the brief and trusted skills remain.
        let bundle = match self.driver.prepare_lesson_research(&context).await {
            Ok(bundle) => bundle,
            Err(err) => {
                tracing::warn!(%err, topic = %topic.id, "lesson research failed; continuing");
                self.audit(
                    Some(topic.chat.clone()),
                    "lesson.research.failed",
                    bounded(err.to_string(), 300).unwrap_or_default(),
                )
                .await
                .map_err(port_error)?;
                wa_domain::model::LessonResearchBundle::empty(topic.id.clone(), self.clock.now())
            }
        };
        if bundle.topic_id == topic.id && !bundle.digest.trim().is_empty() {
            context.research_digest = Some(bundle.digest.clone());
        }
        self.audit(
            Some(topic.chat.clone()),
            "lesson.research",
            format!("findings={}", bundle.findings.len()),
        )
        .await
        .map_err(port_error)?;
        let text = self.driver.compose_lesson(&context).await?;
        let text = present(text, MAX_LESSON_CHARS).ok_or_else(|| {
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
        session.lesson_research = if bundle.topic_id == topic.id && !bundle.digest.trim().is_empty()
        {
            Some(bundle.clone())
        } else {
            None
        };
        session.updated_at = now;
        let mut opening_events = vec![self.session_event(
            &topic.chat,
            SessionEventKind::ToolResult,
            format!(
                "Lesson research for {}: {} source(s)",
                topic.id,
                bundle.findings.len()
            ),
        )];
        opening_events.push(self.session_event(
            &topic.chat,
            SessionEventKind::TopicOpened,
            format!("{}: {}", topic.id, topic.title),
        ));
        self.state
            .append_session_events(&topic.chat, &opening_events)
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

fn short_text(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_owned();
    }
    let mut out = trimmed.chars().take(limit).collect::<String>();
    out.push('…');
    out
}

fn looks_like_json(raw: &str) -> bool {
    matches!(raw.trim_start().chars().next(), Some('{' | '['))
}

fn compact_search_report(query: &str, raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        if looks_like_json(raw) || raw.trim().is_empty() {
            return format!("No readable web result for \"{query}\".");
        }
        return short_text(&format!("SEARCH — {query}\n{}", raw.trim()), 520);
    };
    let Some(results) = value.get("results").and_then(serde_json::Value::as_array) else {
        return format!("I did not find a usable web result for \"{query}\".");
    };
    if results.is_empty() {
        return format!("I did not find a usable web result for \"{query}\".");
    }
    let mut lines = vec![format!(
        "Found {} source(s) for \"{query}\":",
        results.len()
    )];
    for item in results.iter().take(3) {
        let title = item
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Source");
        let url = item
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if title.is_empty() && url.is_empty() {
            continue;
        }
        lines.push(format!(
            "- {}: {}",
            short_text(title, 70),
            short_text(url, 120)
        ));
    }
    if lines.len() == 1 {
        return format!("I did not find a usable web result for \"{query}\".");
    }
    short_text(&lines.join("\n"), 520)
}

fn compact_fetch_report(url: &str, raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        if looks_like_json(raw) || raw.trim().is_empty() {
            return format!("FETCH — {url}\nNo readable page text.");
        }
        return short_text(&format!("FETCH — {url}\n{}", raw.trim()), 520);
    };
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Source");
    let final_url = value
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(url);
    let content = value
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let note = if content.trim().is_empty() {
        "No readable page text.".to_owned()
    } else {
        short_text(content, 320)
    };
    short_text(
        &format!(
            "{}: {}\n{}",
            short_text(title, 80),
            short_text(final_url, 140),
            note
        ),
        520,
    )
}

fn is_search_confirmation(text: &str) -> bool {
    let collapsed = text.trim().to_ascii_lowercase().replace(',', " ");
    let lowered = collapsed.split_whitespace().collect::<Vec<_>>().join(" ");
    let lowered = lowered.trim_end_matches(['.', '!', '?']);
    matches!(
        lowered,
        "yes"
            | "y"
            | "pls do"
            | "please do"
            | "do it"
            | "do that"
            | "go ahead"
            | "yes go ahead"
            | "go on"
            | "yes go on"
            | "ok go on"
            | "okay go on"
            | "please go on"
            | "pls go on"
            | "sure go on"
            | "ok do"
            | "okay do"
            | "sure do"
            | "yes please"
            | "yes pls"
    )
}

fn with_topic_context(query: String, topic: Option<&Topic>) -> String {
    let lowered = query.to_ascii_lowercase();
    let generic = lowered.starts_with("question")
        || lowered.starts_with("practice question")
        || lowered.starts_with("past question");
    if let (true, Some(topic)) = (generic, topic) {
        return format!("{query} ({})", topic.title)
            .chars()
            .take(CHAT_TOOL_ARG_MAX_CHARS)
            .collect();
    }
    query
}

fn confirmation_search_query(events: &[SessionEvent], topic: Option<&Topic>) -> Option<String> {
    let prior = events.iter().rev().find(|event| {
        event.kind == SessionEventKind::TutorMessage
            && event.text.to_ascii_lowercase().contains("search")
    })?;
    let lowered = prior.text.to_ascii_lowercase();
    let raw = [
        "search the web for ",
        "search online for ",
        "search for ",
        "search ",
    ]
    .iter()
    .find_map(|phrase| lowered.split_once(phrase).map(|(_, rest)| rest.trim()))?;
    let mut query = raw.trim_end_matches(['.', '!', '?']).trim().to_owned();
    for article in ["some ", "a ", "the "] {
        if let Some(rest) = query.strip_prefix(article) {
            query = rest.trim().to_owned();
            break;
        }
    }
    if query.is_empty() {
        return None;
    }
    if let Some(topic) = topic {
        query = format!("{query} ({})", topic.title);
    }
    Some(query.chars().take(CHAT_TOOL_ARG_MAX_CHARS).collect())
}

fn clean_research_digest(digest: String) -> Option<String> {
    let mut blocks = Vec::new();
    for block in digest.split("[R").skip(1) {
        let block = format!("[R{block}");
        let unreadable = block.contains('\u{FFFD}')
            || block.contains("Content extraction failed")
            || block
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'));
        if !unreadable {
            blocks.push(block.trim().to_owned());
        }
    }
    let joined = blocks.join("\n\n").trim().to_owned();
    (!joined.is_empty()).then_some(joined)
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
    fn present_renders_markdown_before_bounding() {
        let rendered = present("  **Xylem** carries water.  ", 4000).expect("rendered");
        assert_eq!(rendered, "*Xylem* carries water.");
        assert_eq!(present("**", 4000).as_deref(), Some("**"));
        assert_eq!(present("   ", 4000), None);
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

    #[test]
    fn search_report_is_bounded_and_never_pastes_raw_json() {
        let raw = r#"{"provider":"exa","results":[{"title":"JAMB Physics Wave motion Past Questions","url":"https://example.test/wave","snippet":"Question 1 ... a very long untrusted snippet"},{"title":"JAMB Progressive wave equation","url":"https://example.test/progressive","snippet":"Question 2 ... another long snippet"}]}"#;
        let report = compact_search_report("jamb past questions", raw);
        assert!(report.contains("Found 2 source(s)"));
        assert!(report.contains("https://example.test/wave"));
        assert!(!report.contains('{'));
        assert!(!report.contains("very long untrusted snippet"));
        assert!(report.chars().count() <= 520);
    }

    #[test]
    fn confirmation_reuses_the_prior_search_offer() {
        let chat = ChatId::try_new("group@g.us").expect("valid");
        let events = [SessionEvent {
            id: "event-1".to_owned(),
            chat: chat.clone(),
            seq: 1,
            at: wa_domain::model::Timestamp::from_secs(1_700_000_000),
            kind: SessionEventKind::TutorMessage,
            text: "I can search for some practice questions online for wave motion concepts"
                .to_owned(),
        }];
        let topic = Topic {
            id: wa_domain::model::SkillId::try_new("wave").expect("valid"),
            chat,
            title: "JAMB Physics: Wave Motion".to_owned(),
            body: "Teach wave motion.".to_owned(),
            cadence: wa_domain::model::Cadence::Seconds(86_400),
            next_due: wa_domain::model::Timestamp::from_secs(0),
            status: TopicStatus::Done,
            one_shot: true,
        };
        let query = confirmation_search_query(&events, Some(&topic)).expect("query");
        assert!(query.contains("practice questions online for wave motion concepts"));
        assert!(query.contains("JAMB Physics: Wave Motion"));
        assert!(is_search_confirmation("Yes, go on"));
        assert!(is_search_confirmation("go on"));
        assert!(!is_search_confirmation("go on forever"));
        let contextual = with_topic_context(
            "question, and then ask me the question".to_owned(),
            Some(&topic),
        );
        assert!(contextual.contains("JAMB Physics: Wave Motion"));
    }

    #[test]
    fn stale_binary_research_blocks_are_dropped_before_prompting() {
        let dirty = "[R1] Bad — https://example.test/pdf\n\u{FFFD}binary bytes\n\n\
                     [R2] Good — https://example.test/page\nxylem carries water\n";
        assert_eq!(
            clean_research_digest(dirty.to_owned()).as_deref(),
            Some("[R2] Good — https://example.test/page\nxylem carries water")
        );
    }
}
