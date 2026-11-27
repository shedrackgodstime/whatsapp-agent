//! Deterministic offline model adapter.
//!
//! The typed ports live in `wa-domain`; this crate only decides how candidate
//! content is produced. `EchoReasoner` writes content from labeled evidence and
//! never sees a raw chat, message or sender identity.

use crate::sanitize::redact_raw_identities;
use async_trait::async_trait;
use wa_domain::PortResult;
use wa_domain::error::PortError;
use wa_domain::model::Topic;
use wa_domain::observation::{BoundAction, EvidenceRecord, LabeledEvidence, ModelText, TrustLabel};
use wa_domain::ports::{CompositionRequest, ContentComposer, LessonComposer, ResearchRunner};

/// The first group-authored excerpt, treated strictly as data.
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

/// Deterministic offline adapter used for wiring tests and the default binary.
/// Replacing it with a provider adapter requires no change outside this crate.
#[derive(Debug, Default, Clone, Copy)]
pub struct EchoReasoner;

#[async_trait]
impl ContentComposer for EchoReasoner {
    async fn compose(&self, request: &CompositionRequest) -> PortResult<ModelText> {
        let _ = (&request.working_set, &request.skills, &request.settings);
        let excerpt = redact_raw_identities(group_excerpt(&request.evidence));
        Ok(ModelText::new(format!("echo: {excerpt}")))
    }
}

#[async_trait]
impl ResearchRunner for EchoReasoner {
    async fn run(&self, action: &BoundAction) -> PortResult<Vec<EvidenceRecord>> {
        match action {
            BoundAction::ResearchBound { .. } => {
                // Offline by design: no tools, therefore no evidence is claimed.
                Ok(Vec::new())
            }
            _ => Err(PortError::Unavailable(
                "only bound research actions are supported".to_owned(),
            )),
        }
    }
}

#[async_trait]
impl LessonComposer for EchoReasoner {
    async fn compose(
        &self,
        topic: &Topic,
        _evidence: &[EvidenceRecord],
        _settings: &wa_domain::config::Settings,
    ) -> PortResult<ModelText> {
        Ok(ModelText::new(redact_raw_identities(&topic.body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::config::Settings;
    use wa_domain::model::{Cadence, SkillId, Timestamp, TopicStatus};
    use wa_domain::observation::{
        ActionKind, AuthorityLevel, CapabilityView, EvidenceRef, LabeledText, OpaqueMessageRef,
        OpaqueRef, Provenance, SourceKind, TopicRef, WorkingSet,
    };

    fn request() -> CompositionRequest {
        let source_ref = OpaqueRef::Message(OpaqueMessageRef::new(1, 7));
        CompositionRequest {
            kind: wa_domain::observation::AnswerContentKind::Explanation,
            working_set: WorkingSet {
                observations: Vec::new(),
                events: Vec::new(),
                active_topic: Some(TopicRef::new(1, 1)),
                open_question: None,
                evidence: vec![EvidenceRef::new(1, 2)],
                referent: None,
                capability: CapabilityView {
                    can_reply: true,
                    can_react: false,
                    allowed_emojis: Vec::new(),
                    can_research: false,
                    can_ask_question: false,
                    can_complete_topic: false,
                    can_request_moderation: false,
                    approval_required: vec![ActionKind::Reply],
                    proof_refs: Vec::new(),
                    source_ref: EvidenceRef::new(1, 3),
                    version: "5:test".to_owned(),
                },
                discourse: None,
            },
            evidence: vec![LabeledEvidence {
                excerpt: LabeledText::new(
                    "What carries water in plants?",
                    TrustLabel::DirectGroupText,
                    source_ref,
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

    fn topic() -> Topic {
        Topic {
            id: SkillId::try_new("transport").expect("valid"),
            chat: wa_domain::model::ChatId::try_new("120363414161396572@g.us").expect("valid"),
            title: "Transport in Plants".to_owned(),
            body: "Teach xylem and phloem.".to_owned(),
            cadence: Cadence::Seconds(86_400),
            next_due: Timestamp::from_secs(0),
            status: TopicStatus::Pending,
            one_shot: true,
        }
    }

    #[tokio::test]
    async fn echo_composes_candidate_text_only() {
        let content = ContentComposer::compose(&EchoReasoner, &request())
            .await
            .expect("echo composition");
        assert_eq!(content.value, "echo: What carries water in plants?");
        assert_eq!(content.trust, TrustLabel::DerivedProjection);
    }

    #[tokio::test]
    async fn echo_research_is_typed_and_rejects_other_actions() {
        let research = BoundAction::ResearchBound {
            query: ModelText::new("xylem"),
            allowed_sources: vec![SourceKind::WebSearch],
            topic_ref: TopicRef::new(1, 1),
        };
        assert!(
            EchoReasoner
                .run(&research)
                .await
                .expect("research")
                .is_empty()
        );

        let send = BoundAction::SendBound {
            chat: wa_domain::observation::OpaqueChatRef::new(1, 1),
            reply_to_current: None,
            text: ModelText::new("hello"),
            presentation_done: false,
        };
        assert!(EchoReasoner.run(&send).await.is_err());
    }

    #[tokio::test]
    async fn echo_lesson_uses_only_the_trusted_brief() {
        let lesson = LessonComposer::compose(&EchoReasoner, &topic(), &[], &Settings::default())
            .await
            .expect("lesson");
        assert_eq!(lesson.value, "Teach xylem and phloem.");
    }
}
