//! Composition root.
//!
//! This is the only place that knows every adapter. Nothing else in the workspace
//! decides which implementation of a port is in use.

use std::path::Path;
use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use wa_agent::Agent;
use wa_config::{EnvSecrets, FileConfigProvider, FileSkillSource, FileTopicSource};
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::fakes::SystemClock;
use wa_domain::model::{
    AuditEvent, LessonContext, LessonResearchBundle, ResearchCommand, RuntimeEvent, TurnOutcome,
    TutorRequest,
};
use wa_domain::ports::{
    ApprovalPort, Clock, ConfigProvider, EventPublisher, IdGen, InboundStream, SecretReader,
    SkillSource, StateRepository, TopicSource, TutorDriver,
};
use wa_llm::RuleReasoner;
use wa_scheduler::{IntervalScheduler, TopicScheduler, validate_topics};
use wa_state::SqliteState;
use wa_web::AppState;
#[cfg(not(feature = "live"))]
use wa_whatsapp::DryRunTransport;

/// Process-scoped IDs. A plain sequence restarts at 1 on every boot and would
/// overwrite audit/approval rows in SQLite; the boot stamp keeps them unique.
#[derive(Debug)]
struct RuntimeIdGen {
    prefix: String,
    next: AtomicU64,
}

impl RuntimeIdGen {
    fn new() -> Self {
        let boot = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        Self {
            prefix: format!("wa-{}-{boot}", std::process::id()),
            next: AtomicU64::new(0),
        }
    }
}

impl IdGen for RuntimeIdGen {
    fn new_id(&self) -> String {
        let seq = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{}-{}", self.prefix, seq)
    }
}

/// SSE fan-out. It is a live notification only; the audit row is the record.
#[derive(Debug, Clone)]
struct BroadcastEvents(broadcast::Sender<String>);

impl EventPublisher for BroadcastEvents {
    fn publish(&self, event: RuntimeEvent) {
        let message = match event.chat {
            Some(chat) => format!("{} [{}]: {}", event.kind, chat, event.detail),
            None => format!("{}: {}", event.kind, event.detail),
        };
        let _ = self.0.send(message);
    }
}

/// Stable handle for the current driver. A reload swaps the inner adapter;
/// readers clone it under a short lock so an in-flight model call is never
/// cancelled or blocked by the swap.
struct HotDriver {
    current: RwLock<Arc<dyn TutorDriver>>,
}

impl HotDriver {
    fn new(initial: Arc<dyn TutorDriver>) -> Self {
        Self {
            current: RwLock::new(initial),
        }
    }

    fn swap(&self, next: Arc<dyn TutorDriver>) {
        *self.current.write().expect("driver lock poisoned") = next;
    }
}

#[async_trait]
impl TutorDriver for HotDriver {
    async fn drive_turn(&self, request: &TutorRequest) -> PortResult<TurnOutcome> {
        let current = self.current.read().expect("driver lock poisoned").clone();
        current.drive_turn(request).await
    }

    async fn run_research(&self, command: ResearchCommand) -> PortResult<String> {
        let current = self.current.read().expect("driver lock poisoned").clone();
        current.run_research(command).await
    }

    async fn prepare_lesson_research(
        &self,
        context: &LessonContext,
    ) -> PortResult<LessonResearchBundle> {
        let current = self.current.read().expect("driver lock poisoned").clone();
        current.prepare_lesson_research(context).await
    }

    async fn compose_lesson(&self, context: &LessonContext) -> PortResult<String> {
        let current = self.current.read().expect("driver lock poisoned").clone();
        current.compose_lesson(context).await
    }

    async fn compact(
        &self,
        previous: &wa_domain::model::SessionSummary,
        events: &[wa_domain::model::SessionEvent],
    ) -> PortResult<wa_domain::model::SessionSummary> {
        let current = self.current.read().expect("driver lock poisoned").clone();
        current.compact(previous, events).await
    }
}

/// Select the driver at the composition root only. Missing credentials are not
/// fatal: the service still runs with deterministic offline replies.
fn build_driver(settings: &Settings, secrets: &dyn SecretReader) -> Arc<dyn TutorDriver> {
    #[cfg(feature = "rig")]
    {
        match wa_llm::RigReasoner::from_settings(settings, secrets) {
            Ok(driver) => {
                tracing::info!(model = %settings.default_model, "model-backed tutor driver enabled");
                Arc::new(driver)
            }
            Err(err) => {
                tracing::warn!(%err, "model-backed driver unavailable; using rule driver");
                Arc::new(RuleReasoner)
            }
        }
    }
    #[cfg(not(feature = "rig"))]
    {
        let _ = (settings, secrets);
        tracing::info!("rig feature disabled; using rule driver");
        Arc::new(RuleReasoner)
    }
}

/// Backoff that also wakes on shutdown. Returns `false` when cancelled.
async fn pause_or_cancel(duration: Duration, cancel: &tokio_util::sync::CancellationToken) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(duration) => true,
    }
}

/// Seed the trusted lesson plan once. Existing rows keep their cursors, so a
/// restart never re-sends a lesson or resets its schedule.
async fn seed_topics(
    source: &dyn TopicSource,
    state: &dyn StateRepository,
    clock: &dyn Clock,
    ids: &dyn IdGen,
    events: &dyn EventPublisher,
) -> anyhow::Result<()> {
    let topics = validate_topics(&source.load()?)?;
    let total = topics.len();
    let mut seeded = 0usize;
    for topic in topics {
        let known = state.load_topics(&topic.chat).await?;
        if known.iter().any(|item| item.id == topic.id) {
            continue;
        }
        state.save_topic(&topic).await?;
        seeded += 1;
    }
    let event = AuditEvent {
        id: ids.new_id(),
        at: clock.now(),
        chat: None,
        kind: "topics.loaded".into(),
        detail: format!("seeded {seeded} of {total}"),
    };
    state.append_audit(&event).await?;
    events.publish(RuntimeEvent {
        kind: event.kind,
        chat: event.chat,
        detail: event.detail,
    });
    tracing::info!(seeded, total, "trusted lesson plan loaded");
    Ok(())
}

fn main() -> anyhow::Result<()> {
    // The live bridge has deep async call chains (transport -> bridge -> Signal
    // session handling). Tokio's default worker stack was too small in live
    // testing, so the composition root sets the worker stack explicitly.
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(32 * 1024 * 1024)
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .json()
        .init();

    let config_path = std::env::var("WA_CONFIG").unwrap_or_else(|_| "config/config.toml".into());
    let config_dir = Path::new(&config_path)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let config = Arc::new(FileConfigProvider::load(&config_path)?);
    let settings = config.snapshot();

    let state = Arc::new(SqliteState::open(Path::new("var/agent.db"))?);
    // Local development keeps values in .env; on the VPS the same names come
    // from the systemd EnvironmentFile. Real env vars always win over .env.
    let secrets = Arc::new(EnvSecrets::with_dotenv(Path::new(".env")));
    let secret_reader: Arc<dyn SecretReader> = secrets.clone();
    let driver = Arc::new(HotDriver::new(build_driver(
        &settings,
        secret_reader.as_ref(),
    )));
    #[cfg(feature = "live")]
    let transport = {
        let live = Arc::new(wa_whatsapp::WhatsAppTransport::start(&settings)?);
        tracing::info!(db = %settings.whatsapp.db_path, "live WhatsApp transport started");
        live
    };
    #[cfg(not(feature = "live"))]
    let transport = Arc::new(DryRunTransport::default());
    let scheduler = Arc::new(IntervalScheduler::default());
    let skills: Arc<dyn SkillSource> = Arc::new(FileSkillSource::new(config_dir));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGen> = Arc::new(RuntimeIdGen::new());
    let topic_source: Arc<dyn TopicSource> = Arc::new(FileTopicSource::new(config_dir));
    let (events, _receiver) = broadcast::channel::<String>(64);
    let event_publisher: Arc<dyn EventPublisher> = Arc::new(BroadcastEvents(events.clone()));
    seed_topics(
        topic_source.as_ref(),
        state.as_ref(),
        clock.as_ref(),
        ids.as_ref(),
        event_publisher.as_ref(),
    )
    .await?;

    let agent = Arc::new(Agent::new(
        driver.clone(),
        transport.clone(),
        transport.clone(),
        scheduler.clone(),
        transport.clone(),
        state.clone(),
        config.clone(),
        skills,
        clock.clone(),
        ids.clone(),
        event_publisher.clone(),
    ));

    let approvals: Arc<dyn ApprovalPort> = agent.clone();
    let web_state = Arc::new(AppState {
        config: config.clone(),
        state: state.clone(),
        secrets: secret_reader.clone(),
        approvals,
        events: events.clone(),
        ids: ids.clone(),
        clock: clock.clone(),
    });
    let router = wa_web::build_router(web_state);
    let listener = tokio::net::TcpListener::bind(&settings.admin.bind).await?;
    let cancel = CancellationToken::new();
    let web_cancel = cancel.clone();

    let web_task = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, router)
            .with_graceful_shutdown(async move { web_cancel.cancelled().await })
            .await
        {
            tracing::error!(%err, "web server failed");
        }
    });

    let inbound_task = {
        let agent = Arc::clone(&agent);
        let transport = Arc::clone(&transport);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                // A transport adapter may block indefinitely in `next`. Cancellation
                // must not depend on it waking up, so race every wait against the
                // shutdown token instead of polling `is_cancelled` between calls.
                let next = tokio::select! {
                    _ = cancel.cancelled() => break,
                    next = transport.next() => next,
                };
                match next {
                    Ok(Some(message)) => {
                        if let Err(err) = agent.handle(message).await {
                            tracing::warn!(%err, "inbound handling failed");
                        }
                    }
                    Ok(None) => {
                        if !pause_or_cancel(Duration::from_millis(100), &cancel).await {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, "inbound stream error");
                        if !pause_or_cancel(Duration::from_millis(500), &cancel).await {
                            break;
                        }
                    }
                }
            }
        })
    };

    let interval_task = {
        let scheduler = Arc::clone(&scheduler);
        let sink: Arc<dyn wa_domain::ports::MessageSink> = transport.clone();
        let clock = Arc::clone(&clock);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            scheduler
                .run(
                    sink.as_ref(),
                    clock.as_ref(),
                    Duration::from_secs(1),
                    cancel,
                )
                .await;
        })
    };

    let topic_task = {
        let topics = Arc::new(
            TopicScheduler::with_source(16, Arc::clone(&topic_source))
                .with_events(Arc::clone(&event_publisher)),
        );
        let agent = Arc::clone(&agent);
        let state = Arc::clone(&state);
        let config = Arc::clone(&config);
        let clock = Arc::clone(&clock);
        let ids = Arc::clone(&ids);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            topics
                .run(
                    state.as_ref(),
                    agent.as_ref(),
                    config.as_ref(),
                    clock.as_ref(),
                    ids.as_ref(),
                    Duration::from_secs(1),
                    cancel,
                )
                .await;
        })
    };

    let config_task = {
        let config = Arc::clone(&config);
        let state = Arc::clone(&state);
        let driver = Arc::clone(&driver);
        let secrets = Arc::clone(&secrets);
        let secret_reader = Arc::clone(&secret_reader);
        let clock = Arc::clone(&clock);
        let ids = Arc::clone(&ids);
        let events = Arc::clone(&event_publisher);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    changed = config.changed() => {
                        match changed {
                            Ok(next) => {
                                events.publish(RuntimeEvent {
                                    kind: "config.reload".to_owned(),
                                    chat: None,
                                    detail: next.default_model.clone(),
                                });
                                let event = AuditEvent {
                                    id: ids.new_id(),
                                    at: clock.now(),
                                    chat: None,
                                    kind: "config.reload".into(),
                                    detail: next.default_model.clone(),
                                };
                                if let Err(err) = state.append_audit(&event).await {
                                    tracing::warn!(%err, "audit write failed");
                                }
                                // Routes and credentials are live after the
                                // same reload that published /settings. A local
                                // .env edit is picked up here; process variables
                                // still win and need a service restart.
                                secrets.reload();
                                driver.swap(build_driver(&next, secret_reader.as_ref()));
                            }
                            Err(err) => tracing::warn!(%err, "config watch ended"),
                        }
                    }
                }
            }
        })
    };

    #[cfg(feature = "live")]
    tracing::info!(bind = %settings.admin.bind, "wa-app ready (live WhatsApp mode)");
    #[cfg(not(feature = "live"))]
    tracing::info!(bind = %settings.admin.bind, "wa-app ready (dry-run mode)");
    tokio::signal::ctrl_c().await?;
    cancel.cancel();

    #[cfg(feature = "live")]
    {
        transport.stop();
        let _ = transport.wait_stopped(Duration::from_secs(5)).await;
    }

    let _ = tokio::time::timeout(Duration::from_secs(5), web_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), inbound_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), interval_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), topic_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), config_task).await;
    tracing::info!("graceful shutdown complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::fakes::sample_request;
    use wa_domain::model::{Cadence, ChatId, SkillId, Timestamp, Topic, TopicStatus};

    struct FixedDriver(&'static str);

    #[async_trait]
    impl TutorDriver for FixedDriver {
        async fn drive_turn(&self, _request: &TutorRequest) -> PortResult<TurnOutcome> {
            Ok(TurnOutcome {
                text: Some(self.0.to_owned()),
                steps: 1,
                ..TurnOutcome::default()
            })
        }

        async fn compose_lesson(&self, _context: &LessonContext) -> PortResult<String> {
            Ok(self.0.to_owned())
        }
    }

    fn sample_lesson_context() -> LessonContext {
        LessonContext {
            topic: Topic {
                id: SkillId::try_new("transport").expect("valid id"),
                chat: ChatId::try_new("120363414161396572@g.us").expect("valid chat"),
                title: "Transport in Plants".to_owned(),
                body: "Trusted brief".to_owned(),
                cadence: Cadence::Seconds(86_400),
                next_due: Timestamp::from_secs(0),
                status: TopicStatus::Pending,
                one_shot: true,
            },
            skills: Vec::new(),
            research_digest: None,
            now: Timestamp::from_secs(1_700_000_000),
            settings: Settings::default(),
        }
    }

    #[tokio::test]
    async fn reload_swaps_the_driver_without_replacing_the_handle() {
        let hot = HotDriver::new(Arc::new(FixedDriver("first")));
        let request = sample_request();
        let first = hot.drive_turn(&request).await.expect("first");
        assert_eq!(first.text.as_deref(), Some("first"));

        hot.swap(Arc::new(FixedDriver("second")));
        let second = hot.drive_turn(&request).await.expect("second");
        assert_eq!(second.text.as_deref(), Some("second"));
    }

    #[tokio::test]
    async fn reload_swaps_the_lesson_composer_without_replacing_the_handle() {
        let hot = HotDriver::new(Arc::new(FixedDriver("first lesson")));
        let context = sample_lesson_context();
        assert_eq!(
            hot.compose_lesson(&context).await.expect("first"),
            "first lesson"
        );

        hot.swap(Arc::new(FixedDriver("second lesson")));
        assert_eq!(
            hot.compose_lesson(&context).await.expect("second"),
            "second lesson"
        );
    }
}
