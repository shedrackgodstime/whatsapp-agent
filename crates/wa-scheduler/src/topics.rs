//! Dated, topic-driven lesson dispatch.
//!
//! The topic row carries a *brief*, destination, date/cadence, and cursor. It
//! decides when a lesson opens and which group receives it; the model decides
//! what the lesson says. Group messages never select a recipient or rewrite a
//! lesson. A tick reads due topics, checks the chat allowlist, asks a
//! `LessonWriter` to compose and send the lesson, and only then advances the
//! cursor.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::error::PortError;
use wa_domain::model::{AuditEvent, RuntimeEvent, SkillId, Timestamp, Topic, TopicStatus};
use wa_domain::policy::is_chat_allowed;
use wa_domain::ports::{
    Clock, ConfigProvider, EventPublisher, IdGen, LessonWriter, TopicSource, TypedStateRepository,
};

const RECONCILE_LIMIT: usize = 200;
/// Far-future cursor for a one-shot topic that has already opened a lesson.
const RETIRED_DUE: i64 = 4_102_444_800; // 2100-01-01 UTC
/// A model/tool failure must not turn into a one-second retry storm.
const RETRY_DELAY_SECS: i64 = 60;

/// Bounds how many lessons one tick can release, even if many are overdue.
/// With a `TopicSource`, each tick reconciles the trusted file into state while
/// preserving saved cursors, so SSH edits to lesson content take effect live.
#[derive(Clone)]
pub struct TopicScheduler {
    batch: usize,
    source: Option<Arc<dyn TopicSource>>,
    events: Option<Arc<dyn EventPublisher>>,
}

impl Default for TopicScheduler {
    fn default() -> Self {
        Self::new(16)
    }
}

impl TopicScheduler {
    pub fn new(batch: usize) -> Self {
        Self {
            batch: batch.max(1),
            source: None,
            events: None,
        }
    }

    pub fn with_source(batch: usize, source: Arc<dyn TopicSource>) -> Self {
        Self {
            batch: batch.max(1),
            source: Some(source),
            events: None,
        }
    }

    pub fn with_events(mut self, events: Arc<dyn EventPublisher>) -> Self {
        self.events = Some(events);
        self
    }

    /// One deterministic tick. Returns the number of lessons delivered.
    pub async fn tick_once(
        &self,
        state: &dyn TypedStateRepository,
        lessons: &dyn LessonWriter,
        config: &dyn ConfigProvider,
        clock: &dyn Clock,
        ids: &dyn IdGen,
    ) -> PortResult<usize> {
        if let Some(source) = &self.source {
            self.reconcile(state, source.as_ref()).await?;
        }
        let now = clock.now();
        let settings = config.snapshot();
        let due = state.list_due_topics(now, self.batch).await?;
        let mut delivered = 0usize;

        for topic in due {
            match self
                .dispatch_one(&topic, now, &settings, state, lessons, ids)
                .await
            {
                Ok(true) => delivered += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(topic = %topic.id, %err, "topic dispatch failed");
                    if let Err(defer_err) =
                        self.defer(state, &topic, now, ids, &err.to_string()).await
                    {
                        tracing::warn!(topic = %topic.id, %defer_err, "topic defer failed");
                    }
                }
            }
        }
        Ok(delivered)
    }

    /// The file owns lesson content; state owns the schedule cursor. A row that
    /// changes destination is left untouched — retargeting needs an explicit
    /// control-plane write rather than an accidental file edit.
    async fn reconcile(
        &self,
        state: &dyn TypedStateRepository,
        source: &dyn TopicSource,
    ) -> PortResult<()> {
        let planned = validate_topics(&source.load()?)?;
        let existing = state.list_topics(RECONCILE_LIMIT).await?;
        for mut topic in planned {
            if let Some(current) = existing.iter().find(|item| item.id == topic.id) {
                if current.chat != topic.chat {
                    tracing::warn!(
                        topic = %topic.id,
                        "topic destination changed in file; keeping saved destination"
                    );
                    if let Some(events) = &self.events {
                        events.publish(RuntimeEvent {
                            kind: "topic.destination_ignored".to_owned(),
                            chat: Some(current.chat.clone()),
                            detail: format!("{} still targets {}", topic.id, current.chat),
                        });
                    }
                    continue;
                }
                // A dated one-shot topic has not run until it is Done, so the
                // file still owns its date: SSH edits to `scheduled_for` take
                // effect live. A recurring topic keeps its saved cursor, and a
                // Done topic can never be reopened by editing the file.
                if current.status != TopicStatus::Pending || !current.one_shot {
                    topic.next_due = current.next_due;
                }
                topic.status = current.status;
            }
            state.save_topic(&topic).await?;
        }
        Ok(())
    }

    async fn dispatch_one(
        &self,
        topic: &Topic,
        now: Timestamp,
        settings: &Settings,
        state: &dyn TypedStateRepository,
        lessons: &dyn LessonWriter,
        ids: &dyn IdGen,
    ) -> PortResult<bool> {
        if let Err(err) = topic.validate() {
            // An invalid operator entry must not spin on every tick. Retire it
            // explicitly so the audit trail explains why it never sent.
            self.audit(state, ids, now, topic, "topic.invalid", &err.to_string())
                .await?;
            state
                .advance_topic(&topic.id, now, TopicStatus::Done)
                .await?;
            return Ok(false);
        }

        if !is_chat_allowed(&topic.chat, settings) {
            self.audit(
                state,
                ids,
                now,
                topic,
                "topic.blocked",
                "chat is not in allowed_chats",
            )
            .await?;
            // Move past this tick without changing the lesson. If the allowlist
            // is widened later the topic can still run on its next cursor.
            let next_due = topic
                .next_due_after(now)
                .map_err(|err| PortError::Invalid(err.to_string()))?;
            state
                .advance_topic(&topic.id, next_due, TopicStatus::Pending)
                .await?;
            return Ok(false);
        }

        // The lesson writer composes the tutorial from the trusted topic brief
        // and delivers it. The scheduler never sends topic text itself, so the
        // model is free to reason, research, and write.
        let delivered = lessons.open_topic(topic).await?;
        if !delivered {
            let next_due = topic
                .next_due_after(now)
                .map_err(|err| PortError::Invalid(err.to_string()))?;
            state
                .advance_topic(&topic.id, next_due, TopicStatus::Pending)
                .await?;
            self.audit(
                state,
                ids,
                now,
                topic,
                "topic.skipped",
                &format!("{} was not opened", topic.id),
            )
            .await?;
            return Ok(false);
        }

        // A dated topic retires after its single opening message; subsequent
        // student replies are handled by the reasoner, never by a repeating
        // timer. Recurring lesson plans stay Pending on their next cursor.
        let (next_due, status) = if topic.one_shot {
            (Timestamp::from_secs(RETIRED_DUE), TopicStatus::Done)
        } else {
            (
                topic
                    .next_due_after(now)
                    .map_err(|err| PortError::Invalid(err.to_string()))?,
                TopicStatus::Pending,
            )
        };
        state.advance_topic(&topic.id, next_due, status).await?;
        self.audit(
            state,
            ids,
            now,
            topic,
            "topic.sent",
            &format!("{} -> {}", topic.id, topic.chat),
        )
        .await?;
        Ok(true)
    }

    /// A failed model call or send is retried later, not every tick. The topic
    /// stays Pending so the dated schedule is preserved.
    async fn defer(
        &self,
        state: &dyn TypedStateRepository,
        topic: &Topic,
        now: Timestamp,
        ids: &dyn IdGen,
        reason: &str,
    ) -> PortResult<()> {
        let next_due = Timestamp::from_secs(now.as_secs().saturating_add(RETRY_DELAY_SECS));
        state
            .advance_topic(&topic.id, next_due, TopicStatus::Pending)
            .await?;
        self.audit(state, ids, now, topic, "topic.deferred", reason)
            .await
    }

    async fn audit(
        &self,
        state: &dyn TypedStateRepository,
        ids: &dyn IdGen,
        now: Timestamp,
        topic: &Topic,
        kind: &str,
        detail: &str,
    ) -> PortResult<()> {
        let event = AuditEvent {
            id: ids.new_id(),
            at: now,
            chat: Some(topic.chat.clone()),
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        };
        state.append_audit(&event).await?;
        if let Some(events) = &self.events {
            events.publish(RuntimeEvent {
                kind: kind.to_owned(),
                chat: event.chat.clone(),
                detail: detail.to_owned(),
            });
        }
        Ok(())
    }

    /// Drive lesson dispatch until cancellation. Interval-based by design; no
    /// timer library is needed because the cursor lives in state.
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        &self,
        state: &dyn TypedStateRepository,
        lessons: &dyn LessonWriter,
        config: &dyn ConfigProvider,
        clock: &dyn Clock,
        ids: &dyn IdGen,
        tick: Duration,
        cancel: CancellationToken,
    ) {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(tick) => {
                    if let Err(err) = self
                        .tick_once(state, lessons, config, clock, ids)
                        .await
                    {
                        tracing::warn!(%err, "topic tick failed");
                    }
                }
            }
        }
    }
}

/// Helper used by the composition root when seeding state from a trusted file.
pub fn validate_topics(topics: &[Topic]) -> PortResult<Vec<Topic>> {
    let mut seen = std::collections::HashSet::new();
    let mut validated = Vec::with_capacity(topics.len());
    for topic in topics {
        let id: &SkillId = &topic.id;
        topic
            .validate()
            .map_err(|err| PortError::Invalid(format!("topic {id}: {err}")))?;
        if !seen.insert(id.clone()) {
            return Err(PortError::Invalid(format!("duplicate topic id {id}")));
        }
        validated.push(topic.clone());
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::config::Settings;
    use wa_domain::fakes::{
        FixedClock, FixedConfig, FixedTopics, InMemoryState, RecordingEvents, RecordingLessons,
        SequentialIdGen,
    };
    use wa_domain::model::{Cadence, ChatId, SkillId};
    use wa_domain::ports::TypedStateRepository;

    const NOW: i64 = 1_700_000_000;

    fn topic(id: &str, chat: &str, due: i64) -> Topic {
        Topic {
            id: SkillId::try_new(id).expect("valid id"),
            chat: ChatId::try_new(chat).expect("valid chat"),
            title: format!("Lesson {id}"),
            body: format!("Stored body for {id}"),
            cadence: Cadence::Seconds(3600),
            next_due: Timestamp::from_secs(due),
            status: TopicStatus::Pending,
            one_shot: false,
        }
    }

    fn settings(allowed: &[&str]) -> Settings {
        Settings {
            allowed_chats: allowed.iter().map(|chat| (*chat).to_owned()).collect(),
            ..Settings::default()
        }
    }

    #[tokio::test]
    async fn opens_only_due_topics_and_does_not_repeat() {
        let state = InMemoryState::default();
        let due = topic("due", "a@g.us", NOW);
        let future = topic("future", "b@g.us", NOW + 100);
        state.save_topic(&due).await.expect("save due");
        state.save_topic(&future).await.expect("save future");

        let lessons = RecordingLessons::default();
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let config = FixedConfig(settings(&[]));
        let ids = SequentialIdGen::default();
        let scheduler = TopicScheduler::default();

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("tick"),
            1
        );
        assert_eq!(lessons.opened().len(), 1);
        assert_eq!(lessons.opened()[0].chat.as_str(), "a@g.us");
        assert_eq!(lessons.opened()[0].id, due.id);

        let stored = state.load_topics(&due.chat).await.expect("load")[0].clone();
        assert_eq!(stored.next_due, Timestamp::from_secs(NOW + 3600));
        assert_eq!(stored.status, TopicStatus::Pending);

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("second tick"),
            0
        );
        assert_eq!(
            lessons.opened().len(),
            1,
            "a lesson must not repeat in one cadence"
        );
    }

    #[tokio::test]
    async fn dated_topic_opens_once_and_retires() {
        let state = InMemoryState::default();
        let mut lesson = topic("driver", "a@g.us", NOW);
        lesson.one_shot = true;
        state.save_topic(&lesson).await.expect("save");

        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&[]));
        let ids = SequentialIdGen::default();
        let scheduler = TopicScheduler::default();
        let clock = FixedClock(Timestamp::from_secs(NOW + 10_000));

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("first tick"),
            1
        );
        assert_eq!(lessons.opened().len(), 1);
        let stored = state.load_topics(&lesson.chat).await.expect("load")[0].clone();
        assert_eq!(stored.status, TopicStatus::Done);

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("second tick"),
            0
        );
        assert_eq!(lessons.opened().len(), 1, "a dated topic must never repeat");
    }

    #[tokio::test]
    async fn later_tick_opens_recurring_lesson() {
        let state = InMemoryState::default();
        let lesson = topic("daily", "a@g.us", NOW);
        state.save_topic(&lesson).await.expect("save");

        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&[]));
        let ids = SequentialIdGen::default();
        let scheduler = TopicScheduler::default();

        scheduler
            .tick_once(
                &state,
                &lessons,
                &config,
                &FixedClock(Timestamp::from_secs(NOW)),
                &ids,
            )
            .await
            .expect("first tick");
        scheduler
            .tick_once(
                &state,
                &lessons,
                &config,
                &FixedClock(Timestamp::from_secs(NOW + 3600)),
                &ids,
            )
            .await
            .expect("second tick");

        assert_eq!(lessons.opened().len(), 2);
    }

    #[tokio::test]
    async fn allowlist_blocks_destination_without_opening_the_lesson() {
        let state = InMemoryState::default();
        let lesson = topic("blocked", "blocked@g.us", NOW);
        state.save_topic(&lesson).await.expect("save");

        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&["allowed@g.us"]));
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let ids = SequentialIdGen::default();

        assert_eq!(
            TopicScheduler::default()
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("tick"),
            0
        );
        assert!(lessons.opened().is_empty());
        let stored = state.load_topics(&lesson.chat).await.expect("load")[0].clone();
        assert_eq!(stored.next_due, Timestamp::from_secs(NOW + 3600));
        assert!(
            state
                .audit()
                .iter()
                .any(|event| event.kind == "topic.blocked")
        );
    }

    #[tokio::test]
    async fn failed_opening_is_deferred_instead_of_retrying_every_tick() {
        let state = InMemoryState::default();
        let lesson = topic("retry", "a@g.us", NOW);
        state.save_topic(&lesson).await.expect("save");

        let lessons = RecordingLessons::failing();
        let config = FixedConfig(settings(&[]));
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let ids = SequentialIdGen::default();

        assert_eq!(
            TopicScheduler::default()
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("tick"),
            0
        );
        let stored = state.load_topics(&lesson.chat).await.expect("load")[0].clone();
        assert_eq!(stored.status, TopicStatus::Pending);
        assert_eq!(
            stored.next_due,
            Timestamp::from_secs(NOW + RETRY_DELAY_SECS)
        );
        assert!(
            state
                .audit()
                .iter()
                .any(|event| event.kind == "topic.deferred")
        );
    }

    #[tokio::test]
    async fn delivery_is_audited_and_published() {
        let state = InMemoryState::default();
        let lesson = topic("audited", "a@g.us", NOW);
        state.save_topic(&lesson).await.expect("save");

        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&[]));
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let ids = SequentialIdGen::default();
        let events = Arc::new(RecordingEvents::default());
        let scheduler = TopicScheduler::default().with_events(events.clone());

        scheduler
            .tick_once(&state, &lessons, &config, &clock, &ids)
            .await
            .expect("tick");
        assert!(state.audit().iter().any(|event| event.kind == "topic.sent"));
        assert!(
            events
                .events()
                .iter()
                .any(|event| event.kind == "topic.sent" && event.chat == Some(lesson.chat.clone()))
        );
    }

    #[tokio::test]
    async fn source_edits_update_content_without_resetting_a_recurring_cursor() {
        let state = InMemoryState::default();
        let saved = topic("lesson", "a@g.us", NOW + 3600);
        state.save_topic(&saved).await.expect("save");

        let mut edited = topic("lesson", "a@g.us", 0);
        edited.body = "Edited body from topics.json".to_owned();
        let scheduler = TopicScheduler::with_source(16, Arc::new(FixedTopics(vec![edited])));
        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&[]));
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let ids = SequentialIdGen::default();

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("tick with reconcile"),
            0
        );
        let stored = state.load_topics(&saved.chat).await.expect("load")[0].clone();
        assert_eq!(stored.body, "Edited body from topics.json");
        assert_eq!(stored.next_due, Timestamp::from_secs(NOW + 3600));

        let later = FixedClock(Timestamp::from_secs(NOW + 3600));
        scheduler
            .tick_once(&state, &lessons, &config, &later, &ids)
            .await
            .expect("due tick");
        assert_eq!(lessons.opened().len(), 1);
        assert_eq!(lessons.opened()[0].body, "Edited body from topics.json");
    }

    #[tokio::test]
    async fn source_edits_move_a_pending_dated_topic() {
        let state = InMemoryState::default();
        let mut saved = topic("dated", "a@g.us", NOW + 3600);
        saved.one_shot = true;
        state.save_topic(&saved).await.expect("save");

        let mut moved = topic("dated", "a@g.us", NOW);
        moved.one_shot = true;
        let scheduler = TopicScheduler::with_source(16, Arc::new(FixedTopics(vec![moved])));
        let lessons = RecordingLessons::default();
        let config = FixedConfig(settings(&[]));
        let clock = FixedClock(Timestamp::from_secs(NOW));
        let ids = SequentialIdGen::default();

        assert_eq!(
            scheduler
                .tick_once(&state, &lessons, &config, &clock, &ids)
                .await
                .expect("tick with reconcile"),
            1
        );
        assert_eq!(lessons.opened().len(), 1);
        let stored = state.load_topics(&saved.chat).await.expect("load")[0].clone();
        assert_eq!(stored.status, TopicStatus::Done);
    }
}
