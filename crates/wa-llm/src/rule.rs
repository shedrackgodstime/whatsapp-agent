use async_trait::async_trait;
use wa_domain::PortResult;
use wa_domain::model::{TurnOutcome, TutorRequest};
use wa_domain::ports::TutorDriver;

/// Offline rule driver used when no provider credentials are available.
///
/// The scheduler owns delivery time, so a `schedule:` prefix is only a write
/// command: the body is replied verbatim and nothing is queued here.
#[derive(Debug, Default, Clone, Copy)]
pub struct RuleReasoner;

#[async_trait]
impl TutorDriver for RuleReasoner {
    async fn drive_turn(&self, request: &TutorRequest) -> PortResult<TurnOutcome> {
        let text = request.inbound.text.trim();
        let reply = if let Some(body) = text.strip_prefix("schedule:") {
            let body = body.trim();
            if body.is_empty() {
                format!("tutor: {text}")
            } else {
                body.to_owned()
            }
        } else {
            format!("tutor: {text}")
        };
        Ok(TurnOutcome {
            text: Some(reply),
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
    async fn schedule_command_only_replies_with_the_body() {
        let mut request = sample_request();
        request.inbound.text = "schedule: JAMB physics — kinematics".to_owned();
        let outcome = RuleReasoner.drive_turn(&request).await.expect("turn");
        assert_eq!(
            outcome.text.as_deref(),
            Some("JAMB physics — kinematics"),
            "the driver must not schedule or queue anything"
        );
        assert!(outcome.question.is_none());
        assert!(outcome.actions.is_empty());
    }
}
