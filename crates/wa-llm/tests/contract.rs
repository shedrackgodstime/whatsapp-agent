#![cfg(feature = "echo")]

use wa_contracts::driver_contract;
use wa_domain::fakes::sample_request;
use wa_llm::EchoReasoner;

#[tokio::test]
async fn echo_driver_passes_contract() {
    let driver = EchoReasoner;
    driver_contract(&driver, &sample_request()).await;
}
