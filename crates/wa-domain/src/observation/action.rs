//! The one typed action union (contract 08 §5).

use serde::{Deserialize, Serialize};

use super::{
    ActionKind, Confidence, Emoji, EvidenceRef, ModelText, ModerationAction, OpaqueMessageRef,
    OpaqueRef, TopicRef,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AnswerContentKind {
    Explanation,
    WorkedExample,
    ExamTrap,
    Recap,
    Affirmation,
    Correction,
    FreshLine,
    Capability,
    ReferentExplanation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SilenceReason {
    OwnMessage,
    Duplicate,
    GroupNoise,
    UnsupportedEvent,
    ReceiptOnly,
    PresenceOnly,
    LowConfidence,
    PolicyDenied,
    ValidationFailed,
    MalformedOutput,
    AwaitingExternalTruth,
    PresencePingLimit,
    NothingToAdd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Verdict {
    Correct,
    Incorrect,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ResearchPurpose {
    PrepareLesson,
    ResolveReferent,
    VerifyFact,
}

/// One action per turn. Targets are validation data only; the binder replaces
/// them from the current verified inbound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TutorAction {
    Silence {
        reason: SilenceReason,
    },
    Answer {
        content: ModelText,
        content_kind: AnswerContentKind,
        topic_refs: Vec<TopicRef>,
        evidence_refs: Vec<EvidenceRef>,
        capability_refs: Vec<EvidenceRef>,
        confidence: Confidence,
    },
    Clarify {
        question: ModelText,
        missing_ref: super::OpaqueRef,
    },
    React {
        emoji: Emoji,
        target_ref: OpaqueMessageRef,
    },
    AskTrackedQuestion {
        question: ModelText,
    },
    GradeAttempt {
        item_ref: EvidenceRef,
        chosen: ModelText,
        verdict: Verdict,
        explanation: ModelText,
    },
    Research {
        query: ModelText,
        purpose: ResearchPurpose,
        topic_ref: TopicRef,
    },
    CompleteTopic {
        topic_ref: TopicRef,
    },
    RequestModeration {
        action: ModerationAction,
        reason: ModelText,
        /// Bound from the current verified inbound, never from group text.
        target_ref: OpaqueRef,
    },
}

impl TutorAction {
    /// The canonical kind of a side-effecting action. Silence has no side-effect
    /// kind and must never be mapped into an approval or capability bucket.
    pub fn action_kind(&self) -> Option<ActionKind> {
        match self {
            Self::Silence { .. } => None,
            Self::Answer { .. } | Self::GradeAttempt { .. } => Some(ActionKind::Answer),
            Self::Clarify { .. } => Some(ActionKind::Clarify),
            Self::React { .. } => Some(ActionKind::React),
            Self::AskTrackedQuestion { .. } => Some(ActionKind::AskQuestion),
            Self::Research { .. } => Some(ActionKind::Research),
            Self::CompleteTopic { .. } => Some(ActionKind::CompleteTopic),
            Self::RequestModeration { action, .. } => Some(action.action_kind()),
        }
    }

    pub fn is_silence(&self) -> bool {
        matches!(self, Self::Silence { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_canonical_kind() {
        let answer = TutorAction::Answer {
            content: ModelText::new("Newton's laws explain the quoted tutorial."),
            content_kind: AnswerContentKind::ReferentExplanation,
            topic_refs: Vec::new(),
            evidence_refs: Vec::new(),
            capability_refs: Vec::new(),
            confidence: 90,
        };
        assert_eq!(answer.action_kind(), Some(ActionKind::Answer));
        assert!(!answer.is_silence());
        assert_eq!(
            TutorAction::Silence {
                reason: SilenceReason::PresencePingLimit
            }
            .action_kind(),
            None
        );
    }
}
