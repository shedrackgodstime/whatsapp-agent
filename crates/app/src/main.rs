use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use async_trait::async_trait;
use clap::Parser;
use tracing_subscriber::EnvFilter;
use whatsapp_agent_agent::{AgentRunner, GenAiProvider, InboundEvent};
use whatsapp_agent_cli::Cli;
use whatsapp_agent_core::{ChangeNotifier, ControlChangeEvent, ControlService, CoreError};
use whatsapp_agent_store_sqlite::SqliteStore;

/// Logs domain change events until live agent reload wiring is connected.
#[derive(Debug, Default)]
struct TracingNotifier;

#[async_trait]
impl ChangeNotifier for TracingNotifier {
    async fn notify(&self, event: ControlChangeEvent) -> Result<(), CoreError> {
        tracing::debug!(?event, "control-plane state updated");
        Ok(())
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    init_tracing();

    let cli = Cli::parse();
    let store = match SqliteStore::connect(&cli.db).await {
        Ok(store) => Arc::new(store),
        Err(err) => {
            eprintln!("error: failed to initialize database '{}': {err}", cli.db);
            return ExitCode::FAILURE;
        }
    };

    let service = Arc::new(ControlService::new(store.clone(), Arc::new(TracingNotifier)));
    let llm = match GenAiProvider::new(service.clone()) {
        Ok(llm) => Arc::new(llm),
        Err(err) => {
            eprintln!("error: failed to initialize LLM client: {err}");
            return ExitCode::FAILURE;
        }
    };
    let agent = Arc::new(AgentRunner::new(service.clone(), store, llm));

    let agent_for_serve = agent.clone();
    let agent_for_sim = agent.clone();

    match whatsapp_agent_cli::run(
        cli,
        service,
        move |bind, svc| serve_api(bind, svc, agent_for_serve),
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

async fn serve_api(
    bind: SocketAddr,
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|e| format!("failed to bind {bind}: {e}"))?;

    tracing::info!(%bind, "listening for control-plane HTTP requests");

    let app = whatsapp_agent_api::router(service, agent);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| format!("server exited with error: {e}"))
}

async fn shutdown_signal() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::warn!(%err, "failed to listen for ctrl_c signal");
    }
}
