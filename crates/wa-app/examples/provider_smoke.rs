//! One bounded model/tool turn through the real provider path.
//! No WhatsApp transport is involved and no message is sent.
//! Run from the repository root with a key in `.env`:
//!   cargo run -p wa-app --example provider_smoke

use std::path::Path;
use std::time::Duration;

use wa_config::{EnvSecrets, FileConfigProvider};
use wa_domain::fakes::sample_request;
use wa_domain::ports::{ConfigProvider, SecretReader, TutorDriver};
use wa_llm::RigReasoner;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let config = FileConfigProvider::load(Path::new("config/config.toml"))?;
    let settings = config.snapshot();
    let secrets = EnvSecrets::with_dotenv(Path::new(".env"));
    let driver = RigReasoner::from_settings(&settings, &secrets as &dyn SecretReader)?;

    let mut request = sample_request();
    request.settings = settings.clone();
    request.inbound.text = "Give the class a one-line greeting.".to_owned();

    let outcome = tokio::time::timeout(Duration::from_secs(45), driver.drive_turn(&request))
        .await
        .map_err(|_| anyhow::anyhow!("provider call timed out after 45s"))??;
    println!("provider returned: {outcome:?}");
    Ok(())
}
