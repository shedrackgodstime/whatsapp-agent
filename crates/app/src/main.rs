mod config;

use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use clap::Parser;
use tracing_subscriber::EnvFilter;
use whatsapp_agent_agent::tool::Tool;
use whatsapp_agent_agent::{
    AgentRunner, CatalogProvider, CatalogSyllabusTool, GenAiProvider, InboundEvent, WebSearchTool,
};
use whatsapp_agent_api::{AccountProvisioner, ChannelError};
use whatsapp_agent_cli::{Cli, ServeOptions};
use whatsapp_agent_core::{
    ChangeNotifier, ChannelAccount, ControlChangeEvent, ControlService, CoreError, Model, Provider,
};
use whatsapp_agent_mcp::{HttpCatalogClient, HttpWebSearchClient, McpManager};
use whatsapp_agent_orchestrator::{
    Orchestrator, OrchestratorConfig, OrchestratorReloadNotifier,
};
use whatsapp_agent_store_sqlite::SqliteStore;

struct McpReloadTarget {
    mcp: Arc<McpManager>,
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    baseline_tools: Vec<Arc<dyn Tool>>,
}

/// Forwards control-plane updates to the live orchestrator and MCP manager when running.
#[derive(Default)]
struct AppNotifier {
    reload: OnceLock<Arc<OrchestratorReloadNotifier>>,
    mcp_reload: OnceLock<McpReloadTarget>,
}

#[async_trait]
impl ChangeNotifier for AppNotifier {
    async fn notify(&self, event: ControlChangeEvent) -> Result<(), CoreError> {
        tracing::debug!(?event, "control-plane state updated");
        if let Some(reload) = self.reload.get() {
            reload.notify(event.clone()).await?;
        }
        if matches!(event, ControlChangeEvent::McpServersUpdated)
            && let Some(target) = self.mcp_reload.get()
        {
            let mut tools = target.baseline_tools.clone();
            tools.extend(target.mcp.load_tools(&target.service).await);
            target.agent.set_extra_tools(tools).await;
        }
        Ok(())
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::from_filename(config::DEFAULT_ENV_FILE);
    init_tracing();

    let cli = Cli::parse();
    let store = match SqliteStore::connect(&cli.db).await {
        Ok(store) => Arc::new(store),
        Err(err) => {
            eprintln!("error: failed to initialize database '{}': {err}", cli.db);
            return ExitCode::FAILURE;
        }
    };

    let notifier = Arc::new(AppNotifier::default());
    let service = Arc::new(ControlService::new(store.clone(), notifier.clone()));
    seed_nvidia_models_if_needed(&service).await;
    let llm = match GenAiProvider::new(service.clone()) {
        Ok(llm) => Arc::new(llm),
        Err(err) => {
            eprintln!("error: failed to initialize LLM client: {err}");
            return ExitCode::FAILURE;
        }
    };
    let agent = Arc::new(AgentRunner::new(service.clone(), store, llm));
    let mut baseline_tools: Vec<Arc<dyn Tool>> = vec![Arc::new(WebSearchTool::new(
        HttpWebSearchClient::from_env(),
    ))];
    if let Ok(base) = std::env::var("CONTENT_API_BASE_URL")
        && !base.trim().is_empty()
    {
        let key = std::env::var("CONTENT_API_KEY").ok();
        let catalog: Arc<dyn CatalogProvider> = HttpCatalogClient::new(base, key);
        baseline_tools.push(Arc::new(CatalogSyllabusTool::new(catalog)));
    }

    let mcp = McpManager::new();
    let mut initial_tools = baseline_tools.clone();
    initial_tools.extend(mcp.load_tools(&service).await);
    agent.set_extra_tools(initial_tools).await;
    let _ = notifier.mcp_reload.set(McpReloadTarget {
        mcp: mcp.clone(),
        service: service.clone(),
        agent: agent.clone(),
        baseline_tools,
    });

    let agent_for_serve = agent.clone();
    let agent_for_sim = agent.clone();

    match whatsapp_agent_cli::run(
        cli,
        service,
        move |opts, svc| serve_api(opts, svc, agent_for_serve, notifier, mcp),
        move |input| async move {
            let decision = agent_for_sim
                .handle_event(InboundEvent {
                    room_id: input.room_id,
                    sender_name: input.sender_name,
                    content: input.content,
                    external_message_id: input.external_message_id,
                    reply_to: input.reply_to,
                    reaction: input.reaction,
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_string_pretty(&decision).map_err(|e| e.to_string())
        },
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}

async fn seed_nvidia_models_if_needed(service: &ControlService) {
    let has_nvidia_key = std::env::var("NVIDIA_API_KEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let providers = match service.list_providers().await {
        Ok(providers) => providers,
        Err(err) => {
            tracing::warn!(%err, "failed to inspect providers before seeding NVIDIA models");
            return;
        }
    };
    if let Some(provider) = providers.iter().find(|provider| provider.id == "nvidia") {
        if !provider.enabled {
            tracing::info!("not seeding NVIDIA models because the configured provider is disabled");
            return;
        }
    } else {
        if !has_nvidia_key {
            return;
        }
        let provider = Provider {
            id: "nvidia".into(),
            name: "NVIDIA NIM".into(),
            kind: "openai".into(),
            base_url: Some("https://integrate.api.nvidia.com/v1".into()),
            api_key_env: Some("NVIDIA_API_KEY".into()),
            api_key: None,
            enabled: true,
        };
        if let Err(err) = service.upsert_provider(provider).await {
            tracing::warn!(%err, "failed to auto-seed default NVIDIA provider");
            return;
        }
    }

    let existing_models = match service.list_models().await {
        Ok(models) => models,
        Err(err) => {
            tracing::warn!(%err, "failed to inspect models before seeding NVIDIA models");
            return;
        }
    };
    let nemotron_exists = existing_models
        .iter()
        .any(|model| model.id == "nvidia-nemotron-3-5-lightning");
    let models = [
        Model {
            id: "nvidia-nemotron-3-5-lightning".into(),
            provider_id: "nvidia".into(),
            model_name: "nvidia/nemotron-3.5-lightning-30b-a3b".into(),
            display_name: Some("Nemotron 3.5 Lightning 30B (NVIDIA)".into()),
            is_default: !nemotron_exists,
            enabled: true,
        },
        Model {
            id: "nvidia-step-5-preview".into(),
            provider_id: "nvidia".into(),
            model_name: "stepfun-ai/step-5-preview".into(),
            display_name: Some("Step 5 Preview (NVIDIA)".into()),
            is_default: false,
            enabled: true,
        },
        Model {
            id: "nvidia-minimax-m3-1-flash".into(),
            provider_id: "nvidia".into(),
            model_name: "minimaxai/minimax-m3.1-flash".into(),
            display_name: Some("MiniMax M3.1 Flash (NVIDIA)".into()),
            is_default: false,
            enabled: true,
        },
        Model {
            id: "nvidia-mistral-large-4".into(),
            provider_id: "nvidia".into(),
            model_name: "mistralai/mistral-large-4-1t-a52b".into(),
            display_name: Some("Mistral Large 4 (NVIDIA)".into()),
            is_default: false,
            enabled: true,
        },
    ];
    for model in models {
        if existing_models
            .iter()
            .any(|existing| existing.id == model.id)
        {
            continue;
        }
        if let Err(err) = service.upsert_model(model).await {
            tracing::warn!(%err, "failed to auto-seed NVIDIA model");
            return;
        }
    }

    tracing::info!(
        "ensured NVIDIA models are configured (Nemotron 3.5 Lightning first, then Step 5 Preview, MiniMax M3.1 Flash, and Mistral Large 4)"
    );
}

struct WhatsAppAccountProvisioner {
    orch: Arc<Orchestrator>,
}

#[async_trait]
impl AccountProvisioner for WhatsAppAccountProvisioner {
    async fn provision(&self, account: &ChannelAccount) -> Result<(), ChannelError> {
        if account.channel_type != "whatsapp" {
            return Err(ChannelError::InvalidRequest(format!(
                "unsupported channel_type '{}'",
                account.channel_type
            )));
        }
        // Only register if not already registered, or replace cleanly.
        if self.orch.channel_status(&account.id).await.is_err() {
            let mgr = whatsapp_agent_channel_whatsapp::WhatsAppManager::new_with_id(
                &account.id,
                &account.session_db,
                self.orch.clone(),
            );
            self.orch.register_controller(mgr).await;
        }
        Ok(())
    }

    async fn teardown(&self, id: &str) -> Result<(), ChannelError> {
        self.orch.unregister_channel(id).await;
        Ok(())
    }
}

async fn serve_api(
    opts: ServeOptions,
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    notifier: Arc<AppNotifier>,
    mcp: Arc<McpManager>,
) -> Result<(), String> {
    let wa_cfg = service
        .get_channel_config("whatsapp")
        .await
        .map_err(|e| format!("failed to load whatsapp config: {e}"))?;

    let orch = Orchestrator::new(
        service.clone(),
        agent.clone(),
        OrchestratorConfig {
            debounce_window: std::time::Duration::from_millis(wa_cfg.debounce_ms),
            ..OrchestratorConfig::default()
        },
    );
    orch.reload_rooms()
        .await
        .map_err(|e| format!("failed to load rooms: {e}"))?;
    let _ = notifier
        .reload
        .set(Arc::new(OrchestratorReloadNotifier::new(&orch)));

    let mut accounts = service
        .list_channel_accounts()
        .await
        .map_err(|e| format!("failed to load channel accounts: {e}"))?;
    if !accounts.iter().any(|a| a.id == "whatsapp") {
        let default_acc = service
            .upsert_channel_account(ChannelAccount {
                id: "whatsapp".into(),
                channel_type: "whatsapp".into(),
                label: "Default WhatsApp".into(),
                session_db: opts.whatsapp_db.clone(),
                enabled: true,
            })
            .await
            .map_err(|e| format!("failed to register default whatsapp account: {e}"))?;
        accounts.insert(0, default_acc);
    }

    let provisioner = Arc::new(WhatsAppAccountProvisioner { orch: orch.clone() });
    for acc in accounts.iter().filter(|a| a.enabled) {
        if let Err(err) = provisioner.provision(acc).await {
            tracing::warn!(account = %acc.id, %err, "failed to provision channel account");
            continue;
        }
        if let Ok(mut cfg) = service.get_channel_config(&acc.id).await
            && cfg.enabled
        {
            // Resume automatically if auto_connect is enabled OR a saved session DB already exists
            // from an earlier pairing (when auto_connect wasn't persisted yet).
            let has_saved_session = std::path::Path::new(&acc.session_db).exists();
            if cfg.auto_connect || has_saved_session {
                if !cfg.auto_connect {
                    cfg.auto_connect = true;
                    let _ = service.set_channel_config(cfg).await;
                }
                tracing::info!(account = %acc.id, "resuming WhatsApp session on startup");
                if let Err(err) = orch.link_channel(&acc.id).await {
                    tracing::warn!(account = %acc.id, %err, "channel auto_connect failed");
                }
            }
        }
    }

    let scheduler_task = orch.spawn_scheduler(std::time::Duration::from_secs(config::SCHEDULER_POLL_SECS));
    let watchdog_task =
        orch.spawn_channel_watchdog(std::time::Duration::from_secs(config::WATCHDOG_POLL_SECS));

    let listener = tokio::net::TcpListener::bind(opts.bind)
        .await
        .map_err(|e| format!("failed to bind {}: {e}", opts.bind))?;

    tracing::info!(bind = %opts.bind, "listening for control-plane HTTP requests");

    let catalog = std::env::var("CONTENT_API_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|base| {
            let key = std::env::var("CONTENT_API_KEY").ok();
            HttpCatalogClient::new(base, key) as Arc<dyn whatsapp_agent_agent::CatalogProvider>
        });

    let app = whatsapp_agent_api::router_with_accounts(
        service,
        agent,
        orch,
        Some(mcp),
        catalog,
        Some(provisioner),
    );
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut server = std::pin::pin!(std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        }),
    ));

    let result = tokio::select! {
        res = &mut server => {
            res.map_err(|e| format!("server exited with error: {e}"))
        }
        _ = shutdown_signal() => {
            tracing::info!("shutdown signal received; stopping server (press Ctrl+C again to force exit)");
            scheduler_task.abort();
            watchdog_task.abort();
            let _ = shutdown_tx.send(());

            tokio::select! {
                res = &mut server => {
                    res.map_err(|e| format!("server exited with error: {e}"))
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(config::SHUTDOWN_TIMEOUT_SECS)) => {
                    tracing::warn!(
                        "graceful shutdown timed out after {}s; forcing exit",
                        config::SHUTDOWN_TIMEOUT_SECS
                    );
                    Ok(())
                }
                _ = shutdown_signal() => {
                    tracing::warn!("second shutdown signal received; forcing immediate exit");
                    std::process::exit(130);
                }
            }
        }
    };

    scheduler_task.abort();
    watchdog_task.abort();
    result
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::warn!(%err, "failed to listen for ctrl_c signal");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::warn!(%err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
