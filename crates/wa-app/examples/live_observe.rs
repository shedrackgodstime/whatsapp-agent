//! Observe-only live inbound check.
//!
//! This example starts the real WhatsApp transport, waits for pairing, and logs
//! every text message it receives. It deliberately does NOT construct the
//! `Agent`, a `MessageSink`, a `ScheduleSink`, a `GroupMutator`, the topic
//! scheduler, or the HTTP control plane. There is no code path here that can
//! send a message, schedule a send, mark a chat read, or approve an action.
//!
//! Run from a dedicated working directory with its own empty `var/whatsapp.db`:
//!   cargo run -p wa-app --example live_observe --features live
//! Set `WA_CONFIG` to a config copy with `auto_mark_read = false`.

use std::path::Path;
use std::time::Duration;

use wa_config::FileConfigProvider;
use wa_domain::ports::{ConfigProvider, InboundStream};
use wa_whatsapp::WhatsAppTransport;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .json()
        .init();

    let config_path =
        std::env::var("WA_CONFIG").unwrap_or_else(|_| "config/config.toml".to_owned());
    let settings = FileConfigProvider::load(Path::new(&config_path))?.snapshot();
    let transport = WhatsAppTransport::start(&settings)?;

    tracing::info!(
        db = %settings.whatsapp.db_path,
        device = %settings.whatsapp.device_name,
        state = %transport.state(),
        "observe-only live transport started"
    );

    let mut received = 0usize;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!(received, "observe-only: stopping on Ctrl+C");
                break;
            }
            next = transport.next() => match next {
                Ok(Some(inbound)) => {
                    received += 1;
                    tracing::info!(
                        id = %inbound.id,
                        chat = %inbound.chat,
                        kind = ?inbound.chat_kind,
                        from = %inbound.sender,
                        at = inbound.received_at.as_secs(),
                        text = %inbound.text,
                        "observe-only: inbound message"
                    );
                }
                Ok(None) => {
                    tracing::debug!("observe-only: bridge stopped");
                    break;
                }
                Err(err) => {
                    tracing::warn!(%err, "observe-only: inbound error");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            },
        }
    }

    transport.stop();
    let stopped = transport.wait_stopped(Duration::from_secs(5)).await;
    tracing::info!(received, stopped, "observe-only: stopped");
    Ok(())
}
