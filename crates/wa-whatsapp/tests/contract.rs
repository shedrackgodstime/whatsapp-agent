#![cfg(feature = "dry-run")]

use wa_contracts::sink_contract;
use wa_domain::fakes::sample_request;
use wa_whatsapp::DryRunTransport;

#[tokio::test]
async fn dry_run_transport_passes_contract() {
    let transport = DryRunTransport::default();
    let context = sample_request();
    sink_contract(&transport, &context).await;
    assert_eq!(transport.sent().len(), 1);
    assert_eq!(transport.scheduled().len(), 1);
}
