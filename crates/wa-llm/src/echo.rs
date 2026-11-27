use async_trait::async_trait;
use wa_domain::PortResult;
use wa_domain::model::{TurnOutcome, TutorRequest};
use wa_domain::ports::TutorDriver;

/// Deterministic offline driver used for wiring tests and the default binary.
/// Replacing it with rig-core requires no change outside this crate.
#[derive(Debug, Default, Clone, Copy)]
pub struct EchoReasoner;

#[async_trait]
impl TutorDriver for EchoReasoner {
    async fn drive_turn(&self, request: &TutorRequest) -> PortResult<TurnOutcome> {
        Ok(TurnOutcome {
            text: Some(format!("echo: {}", request.inbound.text)),
            steps: 1,
            ..TurnOutcome::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::fakes::sample_request;

    #[tokio::test]
    async fn echo_returns_the_inbound_text_with_a_prefix() {
        let outcome = EchoReasoner
            .drive_turn(&sample_request())
            .await
            .expect("echo turn");
        assert_eq!(outcome.text.as_deref(), Some("echo: Good morning class"));
        assert!(outcome.question.is_none());
        assert!(outcome.actions.is_empty());
        assert_eq!(outcome.steps, 1);
    }
}
