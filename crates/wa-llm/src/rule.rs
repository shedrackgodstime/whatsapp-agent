//! Offline rule-based model adapter.
//!
//! It produces bounded candidate content from typed evidence only. The scheduler
//! owns delivery time and the authority use case owns every action, so this
//! adapter cannot schedule, send, react or approve anything.

use crate::sanitize::redact_raw_identities;
use async_trait::async_trait;
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::error::PortError;
use wa_domain::model::Topic;
use wa_domain::observation::{BoundAction, EvidenceRecord, LabeledEvidence, ModelText, TrustLabel};
use wa_domain::ports::{CompositionRequest, ContentComposer, LessonComposer, ResearchRunner};

fn group_excerpt(evidence: &[LabeledEvidence]) -> &str {
    evidence
        .iter()
        .find(|item| {
            matches!(
                item.excerpt.trust,
                TrustLabel::DirectGroupText
                    | TrustLabel::QuotedGroupText
                    | TrustLabel::ForwardedText
            )
        })
        .map(|item| item.excerpt.value.trim())
        .unwrap_or_default()
}

/// Offline rule adapter used when no provider credentials are available.
#[derive(Debug, Default, Clone, Copy)]
pub struct RuleReasoner;

#[async_trait]
impl ContentComposer for RuleReasoner {
    async fn compose(&self, request: &CompositionRequest) -> PortResult<ModelText> {
        let _ = (
            &request.kind,
            &request.working_set,
            &request.skills,
            &request.settings,
        );
        let excerpt = redact_raw_identities(group_excerpt(&request.evidence));
        Ok(ModelText::new(format!("tutor: {excerpt}")))
    }
}

#[async_trait]
impl ResearchRunner for RuleReasoner {
    async fn run(&self, action: &BoundAction) -> PortResult<Vec<EvidenceRecord>> {
        match action {
            BoundAction::ResearchBound { .. } => Ok(Vec::new()),
            _ => Err(PortError::Unavailable(
                "only bound research actions are supported".to_owned(),
            )),
        }
    }
}

#[async_trait]
impl LessonComposer for RuleReasoner {
    async fn compose(
        &self,
        topic: &Topic,
        _evidence: &[EvidenceRecord],
        _settings: &Settings,
    ) -> PortResult<ModelText> {
        Ok(ModelText::new(redact_raw_identities(&topic.body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::model::{Cadence, ChatId, SkillId, Timestamp, TopicStatus};
    use wa_domain::observation::{
        AuthorityLevel, CapabilityView, EvidenceRef, LabeledText, OpaqueMessageRef, OpaqueRef,
        Provenance, SourceKind, TopicRef, WorkingSet,
    };

    fn request() -> CompositionRequest {
        CompositionRequest {
            kind: wa_domain::observation::AnswerContentKind::FreshLine,
            working_set: WorkingSet {
                observations: Vec::new(),
                events: Vec::new(),
                active_topic: None,
                open_question: None,
                evidence: Vec::new(),
                referent: None,
                capability: CapabilityView {
                    can_reply: true,
                    can_react: false,
                    allowed_emojis: Vec::new(),
                    can_research: false,
                    can_ask_question: false,
                    can_complete_topic: false,
                    can_request_moderation: false,
                    approval_required: Vec::new(),
                    proof_refs: Vec::new(),
                    source_ref: EvidenceRef::new(1, 1),
                    version: "5:test".to_owned(),
                },
                discourse: None,
            },
            evidence: vec![LabeledEvidence {
                excerpt: LabeledText::new(
                    "schedule: JAMB physics kinematics",
                    TrustLabel::DirectGroupText,
                    OpaqueRef::Message(OpaqueMessageRef::new(1, 4)),
                ),
                provenance: Provenance {
                    source_kind: SourceKind::GroupMessage,
                    fetched_at: Timestamp::from_secs(1_700_000_000),
                    topic_ref: None,
                    authority: AuthorityLevel::Derived,
                },
                confidence: 80,
            }],
            skills: Vec::new(),
            settings: Settings::default(),
        }
    }

    #[tokio::test]
    async fn group_text_is_data_not_a_schedule_command() {
        let content = ContentComposer::compose(&RuleReasoner, &request())
            .await
            .expect("composition");
        assert_eq!(content.value, "tutor: schedule: JAMB physics kinematics");
        assert_eq!(content.trust, TrustLabel::DerivedProjection);
    }

    #[tokio::test]
    async fn research_rejects_every_non_research_action() {
        let other = BoundAction::NoopBound {
            reason: wa_domain::observation::SilenceReason::NothingToAdd,
        };
        assert!(RuleReasoner.run(&other).await.is_err());
        let research = BoundAction::ResearchBound {
            query: ModelText::new("JAMB syllabus"),
            allowed_sources: vec![SourceKind::WebSearch],
            topic_ref: TopicRef::new(1, 1),
        };
        assert!(
            RuleReasoner
                .run(&research)
                .await
                .expect("research")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn lesson_cannot_choose_a_chat_or_time() {
        let topic = Topic {
            id: SkillId::try_new("physics").expect("valid"),
            chat: ChatId::try_new("120363414161396572@g.us").expect("valid"),
            title: "Wave Motion".to_owned(),
            body: "Teach amplitude and wavelength.".to_owned(),
            cadence: Cadence::Seconds(86_400),
            next_due: Timestamp::from_secs(9_999),
            status: TopicStatus::Pending,
            one_shot: false,
        };
        let lesson = LessonComposer::compose(&RuleReasoner, &topic, &[], &Settings::default())
            .await
            .expect("lesson");
        assert_eq!(lesson.value, "Teach amplitude and wavelength.");
        assert!(!lesson.value.contains("@g.us"));
    }
}
