//! The one authority-led driver (contract 08 §5, §7, §8, §9, §10).
//!
//! The model supplies content only. Action kind, referent precedence, silence,
//! control authority and capability facts are decided here in deterministic code.

use super::action::{AnswerContentKind, ResearchPurpose, SilenceReason, TutorAction};
use super::memory::WorkingSet;
use super::{
    ContentKind, ControlKind, DiscourseSignal, EvidenceRef, LabeledEvidence, LabeledText,
    ModelText, ModerationAction, OpaqueRef, TopicRef, TutorObservation,
};
use crate::config::Settings;
use crate::error::PortResult;
use crate::model::Timestamp;
use crate::ports::ContentComposer;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionContext {
    pub observation: TutorObservation,
    pub working_set: WorkingSet,
    pub settings: Settings,
    pub skills: Vec<LabeledText>,
    pub evidence: Vec<LabeledEvidence>,
    pub fresh_line_used_at: Option<Timestamp>,
    pub now: Timestamp,
}

/// Decide one action from one observation. This function never reads raw ids,
/// provider JSON, audit prose, or topic words as instructions.
pub async fn decide(
    context: &DecisionContext,
    composer: &dyn ContentComposer,
) -> PortResult<TutorAction> {
    let observation = &context.observation;

    if observation.is_from_me {
        return Ok(TutorAction::Silence {
            reason: SilenceReason::OwnMessage,
        });
    }

    match &observation.content {
        ContentKind::DeliveryReceipt { .. } => {
            return Ok(TutorAction::Silence {
                reason: SilenceReason::ReceiptOnly,
            });
        }
        ContentKind::Presence { .. } => {
            return Ok(TutorAction::Silence {
                reason: SilenceReason::PresenceOnly,
            });
        }
        ContentKind::OutboundStatus { .. }
        | ContentKind::ReactionAdded { .. }
        | ContentKind::ReactionRemoved { .. }
        | ContentKind::Revoke { .. }
        | ContentKind::PollCreated { .. }
        | ContentKind::PollVote { .. }
        | ContentKind::LocationView { .. }
        | ContentKind::ContactView { .. }
        | ContentKind::MediaOnly { .. }
        | ContentKind::Unknown { .. } => {
            return Ok(TutorAction::Silence {
                reason: SilenceReason::UnsupportedEvent,
            });
        }
        ContentKind::Edit { .. } => {
            return compose(
                context,
                composer,
                AnswerContentKind::ReferentExplanation,
                Vec::new(),
                Vec::new(),
            )
            .await;
        }
        ContentKind::Control { command_kind, .. } => {
            return control_action(context, composer, command_kind).await;
        }
        ContentKind::Text { .. } | ContentKind::Caption { .. } => {}
    }

    let discourse = observation
        .discourse
        .or_else(|| match &observation.content {
            ContentKind::Text { body, .. } => {
                super::discourse::perceive_capability_probe(&body.value)
            }
            ContentKind::Caption { caption, .. } => {
                super::discourse::perceive_capability_probe(&caption.value)
            }
            _ => None,
        });

    match discourse {
        Some(DiscourseSignal::PresencePing { .. }) => {
            let fresh = context.fresh_line_used_at.is_some_and(|used| {
                context.now.as_secs().saturating_sub(used.as_secs())
                    < i64::from(context.settings.presence_fresh_line_window_secs)
            });
            if fresh {
                return Ok(TutorAction::Silence {
                    reason: SilenceReason::PresencePingLimit,
                });
            }
            return compose(
                context,
                composer,
                AnswerContentKind::FreshLine,
                Vec::new(),
                Vec::new(),
            )
            .await;
        }
        Some(DiscourseSignal::CapabilityProbe { .. }) => {
            return compose(
                context,
                composer,
                AnswerContentKind::Capability,
                Vec::new(),
                context.observation.capability.proof_refs.clone(),
            )
            .await;
        }
        Some(DiscourseSignal::ReferentialQuestion { confidence })
            if confidence < context.settings.presence_ping_confidence_threshold =>
        {
            return Ok(TutorAction::Silence {
                reason: SilenceReason::LowConfidence,
            });
        }
        _ => {}
    }

    let referent = super::referent::resolve_referent(observation, &context.working_set);
    let kind = if super::referent::is_tool_evidence(&referent) {
        AnswerContentKind::ReferentExplanation
    } else {
        AnswerContentKind::Explanation
    };
    let evidence_refs = match &referent {
        super::ReferentResolution::Resolved { excerpt_ref, .. } => vec![excerpt_ref.clone()],
        super::ReferentResolution::Partial {
            visible_excerpt_ref,
            ..
        } => vec![visible_excerpt_ref.clone()],
        super::ReferentResolution::Unresolvable { .. } => Vec::new(),
    };
    let mut grounded = context.clone();
    grounded.working_set.referent = Some(referent);
    compose(&grounded, composer, kind, evidence_refs, Vec::new()).await
}

async fn compose(
    context: &DecisionContext,
    composer: &dyn ContentComposer,
    kind: AnswerContentKind,
    evidence_refs: Vec<EvidenceRef>,
    capability_refs: Vec<EvidenceRef>,
) -> PortResult<TutorAction> {
    let request = crate::ports::CompositionRequest {
        kind,
        working_set: context.working_set.clone(),
        evidence: context.evidence.clone(),
        skills: context.skills.clone(),
        settings: context.settings.clone(),
    };
    let content = composer.compose(&request).await?;
    if content.value.trim().is_empty() {
        return Ok(TutorAction::Silence {
            reason: SilenceReason::MalformedOutput,
        });
    }
    Ok(TutorAction::Answer {
        content,
        content_kind: kind,
        topic_refs: context
            .working_set
            .active_topic
            .clone()
            .into_iter()
            .collect(),
        evidence_refs,
        capability_refs,
        confidence: 80,
    })
}

async fn control_action(
    context: &DecisionContext,
    composer: &dyn ContentComposer,
    command: &ControlKind,
) -> PortResult<TutorAction> {
    let current = context.observation.message_ref();
    match command {
        ControlKind::React { emoji } => Ok(TutorAction::React {
            emoji: emoji.clone(),
            target_ref: current,
        }),
        ControlKind::Complete => match context.working_set.active_topic.clone() {
            Some(topic_ref) => Ok(TutorAction::CompleteTopic { topic_ref }),
            None => Ok(TutorAction::Silence {
                reason: SilenceReason::NothingToAdd,
            }),
        },
        ControlKind::Ask { question_ref } => {
            let content = evidence_text(context, question_ref)
                .unwrap_or_else(|| ModelText::new("What would you like me to track?"));
            Ok(TutorAction::AskTrackedQuestion { question: content })
        }
        ControlKind::Moderate { action } => {
            let target_ref = match action {
                ModerationAction::Remove => OpaqueRef::Actor(context.observation.actor_ref.clone()),
                ModerationAction::Warn | ModerationAction::Revoke => {
                    OpaqueRef::Message(current.clone())
                }
            };
            Ok(TutorAction::RequestModeration {
                action: *action,
                reason: ModelText::new("operator command"),
                target_ref,
            })
        }
        ControlKind::Reply { text_ref } => {
            let content = evidence_text(context, text_ref).unwrap_or_else(|| ModelText::new(""));
            if content.value.trim().is_empty() {
                return Ok(TutorAction::Silence {
                    reason: SilenceReason::MalformedOutput,
                });
            }
            Ok(TutorAction::Answer {
                content,
                content_kind: AnswerContentKind::Affirmation,
                topic_refs: Vec::new(),
                evidence_refs: vec![text_ref.clone()],
                capability_refs: Vec::new(),
                confidence: 100,
            })
        }
        ControlKind::Search { query_ref } | ControlKind::Fetch { url_ref: query_ref } => {
            let query = evidence_text(context, query_ref).unwrap_or_else(|| ModelText::new(""));
            if query.value.trim().is_empty() {
                return Ok(TutorAction::Silence {
                    reason: SilenceReason::MalformedOutput,
                });
            }
            let topic_ref = context
                .working_set
                .active_topic
                .clone()
                .unwrap_or_else(|| TopicRef::new(0, 0));
            Ok(TutorAction::Research {
                query,
                purpose: ResearchPurpose::VerifyFact,
                topic_ref,
            })
        }
        ControlKind::Audit { .. } | ControlKind::Tools => {
            compose(
                context,
                composer,
                AnswerContentKind::Capability,
                Vec::new(),
                context.observation.capability.proof_refs.clone(),
            )
            .await
        }
    }
}

fn evidence_text(context: &DecisionContext, reference: &EvidenceRef) -> Option<ModelText> {
    context
        .evidence
        .iter()
        .find(|candidate| candidate.excerpt.source_ref == OpaqueRef::Evidence(reference.clone()))
        .map(|record| ModelText::new(record.excerpt.value.clone()))
}
