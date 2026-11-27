#![cfg(feature = "sqlite")]

use wa_contracts::{config_contract, observation_store_contract, state_contract};
use wa_domain::fakes::{FixedConfig, InMemoryState, sample_request};
use wa_state::SqliteState;

#[tokio::test]
async fn sqlite_state_passes_contract() {
    let state = SqliteState::in_memory().expect("sqlite opens");
    state_contract(&state, &sample_request()).await;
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
        state_contract(&state, &sample_request()).await;
        observation_store_contract(&state).await;
        let provider = FixedConfig(wa_domain::config::Settings::default());
        config_contract(&provider).await;
    });
}
