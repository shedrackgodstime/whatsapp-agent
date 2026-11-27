//! Typed memory and evidence (contract 08 §4).
//!
//! The prose `SessionSummary` is a derived projection. The event log and the
//! working set rebuilt from it are the only source of truth for decisions.

use serde::{Deserialize, Serialize};

use super::{
    CapabilityView, Confidence, DiscourseSignal, EvidenceRef, LabeledEvidence, LabeledText,
    ModerationRef, OpaqueMessageRef, OpaqueRef, Provenance, QuestionRef, ReferentResolution,
    TopicRef,
};
use crate::model::{QuestionFingerprint, Timestamp};

/// A tool call is recorded as a typed event, never as prose to reparse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ToolKind {
    WebSearch,
    FetchUrl,
    ReplyToMessage,
    ReactToMessage,
    AskQuestion,
    MarkTopicComplete,
    RequestModeration,
}

/// Append-only typed session fact. `Compacted` appends a marker; it never
/// rewrites history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TypedSessionEvent {
    TopicOpened {
        topic_ref: TopicRef,
        brief_ref: EvidenceRef,
        occurred_at: Timestamp,
    },
    StudentMessage {
        observation_ref: OpaqueMessageRef,
        text_ref: EvidenceRef,
    },
    TutorMessage {
        observation_ref: OpaqueMessageRef,
        text_ref: EvidenceRef,
        intent_ref: super::ActionRef,
    },
    QuestionAsked {
        question_ref: QuestionRef,
        fingerprint: QuestionFingerprint,
        occurred_at: Timestamp,
    },
    QuestionAnswered {
        question_ref: QuestionRef,
        answer_observation_ref: OpaqueMessageRef,
    },
    EvidenceRecorded {
        evidence_ref: EvidenceRef,
        source_kind: super::SourceKind,
        trust: super::TrustLabel,
        excerpt_ref: EvidenceRef,
    },
    ReferentResolved {
        from_observation_ref: OpaqueMessageRef,
        to_ref: OpaqueRef,
        status: super::ReferentResolutionStatus,
        confidence: Confidence,
    },
    ToolCalled {
        tool: ToolKind,
        args_ref: EvidenceRef,
    },
    ToolResult {
        tool: ToolKind,
        result_ref: EvidenceRef,
        trust: super::TrustLabel,
    },
    Revision {
        ground_truth_ref: EvidenceRef,
        before_ref: EvidenceRef,
        after_ref: EvidenceRef,
    },
    TopicCompleted {
        topic_ref: TopicRef,
    },
    ModerationRequested {
        moderation_ref: ModerationRef,
    },
    ReactionSent {
        emoji: super::Emoji,
        target_ref: OpaqueMessageRef,
    },
    Compacted {
        preserved_refs: Vec<OpaqueRef>,
    },
}

/// The deterministic, model-facing projection of the current turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingSet {
    pub observations: Vec<OpaqueMessageRef>,
    pub events: Vec<TypedSessionEvent>,
    pub active_topic: Option<TopicRef>,
    pub open_question: Option<QuestionRef>,
    pub evidence: Vec<EvidenceRef>,
    pub referent: Option<ReferentResolution>,
    pub capability: CapabilityView,
    pub discourse: Option<DiscourseSignal>,
}

impl WorkingSet {
    /// Rebuild the working set from append-only typed facts. This is a pure
    /// fold; summary prose is never read.
    pub fn from_events(
        events: &[TypedSessionEvent],
        capability: CapabilityView,
        discourse: Option<DiscourseSignal>,
        observations: Vec<OpaqueMessageRef>,
    ) -> Self {
        let mut active_topic = None;
        let mut open_question = None;
        let mut evidence = Vec::new();
        let referent = None;

        for event in events {
            match event {
                TypedSessionEvent::TopicOpened { topic_ref, .. } => {
                    active_topic = Some(topic_ref.clone());
                }
                TypedSessionEvent::TopicCompleted { .. } => active_topic = None,
                TypedSessionEvent::QuestionAsked { question_ref, .. } => {
                    open_question = Some(question_ref.clone());
                }
                TypedSessionEvent::QuestionAnswered { .. } => open_question = None,
                TypedSessionEvent::EvidenceRecorded { evidence_ref, .. }
                | TypedSessionEvent::ToolResult {
                    result_ref: evidence_ref,
                    ..
                } => {
                    if !evidence.contains(evidence_ref) {
                        evidence.push(evidence_ref.clone());
                    }
                }
                TypedSessionEvent::ReferentResolved { .. } => {
                    // Recorded for audit only. The current turn's referent is
                    // recomputed from the observation and durable log; a folded
                    // projection must never invent trust or an excerpt.
                }
                TypedSessionEvent::Compacted { preserved_refs } => {
                    for preserved in preserved_refs {
                        if let OpaqueRef::Evidence(evidence_ref) = preserved
                            && !evidence.contains(evidence_ref)
                        {
                            evidence.push(evidence_ref.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        Self {
            observations,
            events: events.to_vec(),
            active_topic,
            open_question,
            evidence,
            referent,
            capability,
            discourse,
        }
    }
}

/// Typed evidence with provenance, kept through the pipeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub evidence_ref: EvidenceRef,
    pub excerpt: LabeledText,
    pub provenance: Provenance,
    pub confidence: Confidence,
}

impl From<EvidenceRecord> for LabeledEvidence {
    fn from(record: EvidenceRecord) -> Self {
        Self {
            excerpt: record.excerpt,
            provenance: record.provenance,
            confidence: record.confidence,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{CapabilityView, Emoji, EvidenceRef};

    fn capability() -> CapabilityView {
        CapabilityView {
            can_reply: true,
            can_react: true,
            allowed_emojis: vec![Emoji::try_new("👍", &["👍".to_owned()]).unwrap()],
            can_research: true,
            can_ask_question: true,
            can_complete_topic: true,
            can_request_moderation: true,
            approval_required: Vec::new(),
            proof_refs: Vec::new(),
            source_ref: EvidenceRef::new(1, 1),
            version: "5:test".to_owned(),
        }
    }

    #[test]
    fn working_set_folds_typed_facts_without_prose() {
        let topic = TopicRef::new(1, 1);
        let question = QuestionRef::new(1, 2);
        let evidence = EvidenceRef::new(1, 3);
        let events = vec![
            TypedSessionEvent::TopicOpened {
                topic_ref: topic.clone(),
                brief_ref: evidence.clone(),
                occurred_at: Timestamp::from_secs(1),
            },
            TypedSessionEvent::QuestionAsked {
                question_ref: question.clone(),
                fingerprint: QuestionFingerprint::try_new("digest").unwrap(),
                occurred_at: Timestamp::from_secs(2),
            },
            TypedSessionEvent::EvidenceRecorded {
                evidence_ref: evidence.clone(),
                source_kind: super::super::SourceKind::WebSearch,
                trust: super::super::TrustLabel::ToolEvidence,
                excerpt_ref: evidence.clone(),
            },
        ];
        let set = WorkingSet::from_events(&events, capability(), None, Vec::new());
        assert_eq!(set.active_topic.as_ref(), Some(&topic));
        assert_eq!(set.open_question.as_ref(), Some(&question));
        assert_eq!(set.evidence, vec![evidence]);
    }
}
