//! Composition root.
//!
//! This is the only place that knows every adapter. Nothing else in the workspace
//! decides which implementation of a port is in use. The one runtime path is the
//! typed observation/authority/action path; there is no fallback path.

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
use wa_domain::error::PortError;
use wa_domain::fakes::SystemClock;
use wa_domain::model::{AuditEvent, RuntimeEvent, Topic};
use wa_domain::observation::ModelText;
use wa_domain::ports::{
    ActionSink, ApprovalPort, Clock, ConfigProvider, ContentComposer, EventPublisher, IdGen,
    LessonComposer, ObservationStore, ObservationStream, ResearchRunner, SecretReader, SkillSource,
    TopicSource, TypedStateRepository,
};
#[cfg(test)]
use wa_llm::EchoReasoner;
#[cfg(feature = "rig")]
use wa_llm::RigModelAdapter;
use wa_llm::RuleReasoner;
use wa_scheduler::{TopicScheduler, validate_topics};
use wa_state::SqliteState;
use wa_web::AppState;
#[cfg(not(feature = "live"))]
use wa_whatsapp::DryRunTransport;

/// One process/boot generation for every opaque ref. The transport binder and
/// the authority use case must agree on it; a ref from an older boot never
/// resolves in a new process.
fn process_generation() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(1)
}

/// Process-scoped IDs. A plain sequence restarts at 1 on every boot and would
/// overwrite audit/approval rows in SQLite; the boot generation keeps them unique.
#[derive(Debug)]
struct RuntimeIdGen {
    prefix: String,
    next: AtomicU64,
}

impl RuntimeIdGen {
    fn new(generation: u64) -> Self {
        Self {
            prefix: format!("wa-{}-{generation}", std::process::id()),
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

/// The three content-producing ports from one model adapter.
struct ModelHandle {
    composer: Arc<dyn ContentComposer>,
    research: Arc<dyn ResearchRunner>,
    lessons: Arc<dyn LessonComposer>,
}

/// Stable model handle. A reload swaps all three ports together; an in-flight
/// call keeps using the adapter it started with.
struct HotModel {
    current: RwLock<ModelHandle>,
}

impl HotModel {
    fn new(settings: &Settings, secrets: &dyn SecretReader) -> Self {
        Self {
            current: RwLock::new(build_model(settings, secrets)),
        }
    }

    fn swap(&self, next: ModelHandle) {
        *self.current.write().expect("model lock poisoned") = next;
    }

    fn composer(&self) -> Arc<dyn ContentComposer> {
        Arc::clone(&self.current.read().expect("model lock poisoned").composer)
    }

    fn research(&self) -> Arc<dyn ResearchRunner> {
        Arc::clone(&self.current.read().expect("model lock poisoned").research)
    }

    fn lessons(&self) -> Arc<dyn LessonComposer> {
        Arc::clone(&self.current.read().expect("model lock poisoned").lessons)
    }
}

#[async_trait]
impl ContentComposer for HotModel {
    async fn compose(
        &self,
        request: &wa_domain::ports::CompositionRequest,
    ) -> PortResult<ModelText> {
        self.composer().compose(request).await
    }
}

#[async_trait]
impl ResearchRunner for HotModel {
    async fn run(
        &self,
        action: &wa_domain::observation::BoundAction,
    ) -> PortResult<Vec<wa_domain::observation::EvidenceRecord>> {
        self.research().run(action).await
    }
}

#[async_trait]
impl LessonComposer for HotModel {
    async fn compose(
        &self,
        topic: &Topic,
        evidence: &[wa_domain::observation::EvidenceRecord],
        settings: &Settings,
    ) -> PortResult<ModelText> {
        self.lessons().compose(topic, evidence, settings).await
    }
}

/// Select the content-producing adapter at the composition root only. Missing
/// credentials are not fatal: the service still runs with an offline adapter.
fn build_model(settings: &Settings, secrets: &dyn SecretReader) -> ModelHandle {
    #[cfg(feature = "rig")]
    {
        match RigModelAdapter::from_settings(settings, secrets) {
            Ok(adapter) => {
                tracing::info!(model = %settings.default_model, "model-backed tutor enabled");
                let adapter: Arc<RigModelAdapter> = Arc::new(adapter);
                ModelHandle {
                    composer: adapter.clone(),
                    research: adapter.clone(),
                    lessons: adapter,
                }
            }
            Err(err) => {
                tracing::warn!(%err, "model-backed adapter unavailable; using offline adapter");
                offline_model()
            }
        }
    }
    #[cfg(not(feature = "rig"))]
    {
        let _ = (settings, secrets);
        tracing::info!("rig feature disabled; using offline adapter");
        offline_model()
    }
}

fn offline_model() -> ModelHandle {
    let adapter: Arc<RuleReasoner> = Arc::new(RuleReasoner);
    ModelHandle {
        composer: adapter.clone(),
        research: adapter.clone(),
        lessons: adapter,
    }
}

#[cfg(test)]
fn echo_model() -> ModelHandle {
    let adapter: Arc<EchoReasoner> = Arc::new(EchoReasoner);
    ModelHandle {
        composer: adapter.clone(),
        research: adapter.clone(),
        lessons: adapter,
    }
}

/// Backoff that also wakes on shutdown. Returns `false` when cancelled.
async fn pause_or_cancel(duration: Duration, cancel: &CancellationToken) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(duration) => true,
    }
}

/// Seed the trusted lesson plan once. Existing rows keep their cursors, so a
/// restart never re-sends a lesson or resets its schedule.
async fn seed_topics(
    source: &dyn TopicSource,
    state: &dyn TypedStateRepository,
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
    let generation = process_generation();

    let state = Arc::new(SqliteState::open(Path::new("var/agent.db"))?);
    // Local development keeps values in .env; on the deployed host the same
    // names come from the process environment. Real env vars always win.
    let secrets = Arc::new(EnvSecrets::with_dotenv(Path::new(".env")));
    let secret_reader: Arc<dyn SecretReader> = secrets.clone();
    let model = Arc::new(HotModel::new(&settings, secret_reader.as_ref()));
    #[cfg(feature = "live")]
    let transport = {
        let live = Arc::new(wa_whatsapp::WhatsAppTransport::start_with_generation(
            &settings, generation,
        )?);
        tracing::info!(db = %settings.whatsapp.db_path, "live WhatsApp transport started");
        live
    };
    #[cfg(not(feature = "live"))]
    let transport = Arc::new(DryRunTransport::with_generation(generation));
    let skills: Arc<dyn SkillSource> = Arc::new(FileSkillSource::new(config_dir));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGen> = Arc::new(RuntimeIdGen::new(generation));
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

    let observations: Arc<dyn ObservationStream> = transport.clone();
    let actions: Arc<dyn ActionSink> = transport.clone();
    let typed_state: Arc<dyn TypedStateRepository> = state.clone();
    let store: Arc<dyn ObservationStore> = state.clone();
    let agent = Arc::new(Agent::new(
        observations,
        actions,
        model.research(),
        model.lessons(),
        typed_state.clone(),
        store,
        config.clone(),
        skills,
        model.composer(),
        clock.clone(),
        ids.clone(),
        event_publisher.clone(),
        generation,
    ));

    let approvals: Arc<dyn ApprovalPort> = agent.clone();
    let web_state = Arc::new(AppState {
        config: config.clone(),
        state: typed_state,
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
        let cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                // A transport adapter may block indefinitely in `next`. Cancellation
                // must not depend on it waking up, so race every wait against the
                // shutdown token instead of polling `is_cancelled` between calls.
                let next = tokio::select! {
                    _ = cancel.cancelled() => break,
                    next = agent.next() => next,
                };
                match next {
                    Ok(event) => {
                        if let Err(err) = agent.handle(event).await {
                            tracing::warn!(%err, "inbound handling failed");
                        }
                    }
                    Err(PortError::Cancelled) => break,
                    Err(err) => {
                        tracing::warn!(%err, "observation stream error");
                        if !pause_or_cancel(Duration::from_millis(500), &cancel).await {
                            break;
                        }
                    }
                }
            }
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
        let model = Arc::clone(&model);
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
                                // Routes and credentials are live after the same
                                // reload that published /settings. Process variables
                                // still win over a local .env edit.
                                secrets.reload();
                                model.swap(build_model(&next, secret_reader.as_ref()));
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
    let _ = tokio::time::timeout(Duration::from_secs(5), topic_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), config_task).await;
    tracing::info!("graceful shutdown complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::observation::{
        AuthorityLevel, CapabilityView, EvidenceRef, LabeledText, OpaqueRef, Provenance,
        SourceKind, WorkingSet,
    };
    use wa_domain::ports::CompositionRequest;

    fn request() -> CompositionRequest {
        let evidence_ref = EvidenceRef::new(1, 1);
        CompositionRequest {
            kind: wa_domain::observation::AnswerContentKind::Explanation,
            working_set: WorkingSet {
                observations: Vec::new(),
                events: Vec::new(),
                active_topic: None,
                open_question: None,
                evidence: vec![evidence_ref.clone()],
                referent: None,
                capability: CapabilityView {
                    can_reply: true,
                    can_react: true,
                    allowed_emojis: Vec::new(),
                    can_research: true,
                    can_ask_question: true,
                    can_complete_topic: true,
                    can_request_moderation: true,
                    approval_required: Vec::new(),
                    proof_refs: Vec::new(),
                    source_ref: EvidenceRef::new(1, 0),
                    version: "5:test".to_owned(),
                },
                discourse: None,
            },
            evidence: vec![wa_domain::observation::LabeledEvidence {
                excerpt: LabeledText::new(
                    "photosynthesis",
                    wa_domain::observation::TrustLabel::DirectGroupText,
                    OpaqueRef::Evidence(evidence_ref.clone()),
                ),
                provenance: Provenance {
                    source_kind: SourceKind::GroupMessage,
                    fetched_at: wa_domain::model::Timestamp::from_secs(1),
                    topic_ref: None,
                    authority: AuthorityLevel::UntrustedEvidence,
                },
                confidence: 80,
            }],
            skills: Vec::new(),
            settings: Settings::default(),
        }
    }

    #[tokio::test]
    async fn reload_swaps_all_model_ports_without_replacing_the_handle() {
        let hot = HotModel {
            current: RwLock::new(offline_model()),
        };
        let first = ContentComposer::compose(&hot, &request())
            .await
            .expect("first");
        assert_eq!(first.value, "tutor: photosynthesis");

        hot.swap(echo_model());
        let second = ContentComposer::compose(&hot, &request())
            .await
            .expect("second");
        assert_eq!(second.value, "echo: photosynthesis");
    }
}
