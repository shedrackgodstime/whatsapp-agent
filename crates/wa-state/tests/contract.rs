#![cfg(feature = "sqlite")]

use wa_contracts::{config_contract, observation_store_contract};
use wa_domain::config::Settings;
use wa_domain::fakes::{FixedConfig, InMemoryState};
use wa_state::SqliteState;

#[tokio::test]
async fn sqlite_state_passes_contract() {
    let state = SqliteState::in_memory().expect("sqlite opens");
    observation_store_contract(&state).await;
}

#[test]
fn in_memory_state_passes_contract_via_tokio() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let state = InMemoryState::default();
        observation_store_contract(&state).await;
        let provider = FixedConfig(Settings::default());
        config_contract(&provider).await;
    });
}
