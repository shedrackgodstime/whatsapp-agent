//! Deterministic validation and binding (contract 08 §6).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::action::{SilenceReason, TutorAction};
use super::memory::WorkingSet;
use super::{
    ActionKind, ActionRef, ApprovalRef, CapabilityView, Emoji, EvidenceRef, LabeledEvidence,
    ModerationAction, ModerationRef, OpaqueActorRef, OpaqueChatRef, OpaqueMessageRef, OpaqueRef,
    QuestionRef, TopicRef, TraceRef, TrustLabel,
};
use crate::model::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValidationDenyReason {
    ShapeRejected,
    ActorNotAllowed,
    CapabilityMissing,
    RefUnresolved,
    EvidenceTrustTooLow,
    RateLimited,
    Duplicate,
    ApprovalRequired,
    ApprovalDeniedOrExpired,
    TargetMismatch,
    PresentationViolation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ApprovalState {
    NotRequired,
    Missing,
    Granted,
    DeniedOrExpired,
    Consumed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationContext {
    pub actor_allowed: bool,
    pub chat_ref: OpaqueChatRef,
    pub current_message_ref: OpaqueMessageRef,
    pub actor_ref: OpaqueActorRef,
    pub working_set: WorkingSet,
    pub capability: CapabilityView,
    pub evidence_records: Vec<LabeledEvidence>,
    pub rate_limited: bool,
    pub duplicate: bool,
    pub approval_state: ApprovalState,
    /// True for `/reply`, `/say` and natural reply-equivalent actions. The
    /// policy lookup is the same for every path.
    pub reply_equivalent: bool,
    pub trace_ref: TraceRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValidationResult {
    Valid {
        action_ref: ActionRef,
    },
    Denied {
        reason: ValidationDenyReason,
        trace_ref: TraceRef,
    },
}

impl ValidationResult {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }
}

/// State mutations are concrete variants; no inline pseudo-type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StateMutation {
    CompleteTopic {
        topic_ref: TopicRef,
    },
    RecordModeration {
        moderation_ref: ModerationRef,
        action: ModerationAction,
        target_ref: OpaqueRef,
    },
    RecordAnswer {
        question_ref: QuestionRef,
        answer_observation_ref: OpaqueMessageRef,
    },
    RecordRevision {
        revision_ref: EvidenceRef,
        ground_truth_ref: EvidenceRef,
    },
}

/// A runtime-owned action. Every chat and target is an opaque ref resolved by
/// the transport binder only at execution time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum BoundAction {
    SendBound {
        chat: OpaqueChatRef,
        reply_to_current: Option<OpaqueMessageRef>,
        text: super::ModelText,
        presentation_done: bool,
    },
    ReactBound {
        chat: OpaqueChatRef,
        target: OpaqueMessageRef,
        emoji: Emoji,
    },
    QuestionBound {
        chat: OpaqueChatRef,
        question_ref: QuestionRef,
        text: super::ModelText,
    },
    ResearchBound {
        query: super::ModelText,
        allowed_sources: Vec<super::SourceKind>,
        topic_ref: TopicRef,
    },
    StateBound {
        mutation: StateMutation,
    },
    NoopBound {
        reason: SilenceReason,
    },
}

impl BoundAction {
    /// Apply WhatsApp-native presentation exactly once at the final outbound
    /// boundary. A second call is a no-op because `presentation_done` is set.
    pub fn presented(self) -> Self {
        match self {
            Self::SendBound {
                chat,
                reply_to_current,
                text,
                presentation_done: false,
            } => Self::SendBound {
                chat,
                reply_to_current,
                text: super::ModelText::new(crate::presentation::whatsapp_text(&text.value)),
                presentation_done: true,
            },
            Self::QuestionBound {
                chat,
                question_ref,
                text,
            } => Self::QuestionBound {
                chat,
                question_ref,
                text: super::ModelText::new(crate::presentation::whatsapp_text(&text.value)),
            },
            other => other,
        }
    }
}

/// Canonical content hash from contract 08 §6. NFC, trim and whitespace collapse;
/// do not lowercase, so changed wording changes the fingerprint.
pub fn canonical_content_hash(text: &str) -> String {
    let normalized: String = text.nfc().collect();
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    hex(&Sha256::digest(collapsed.as_bytes()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ApprovalStatus {
    Pending,
    Granted,
    Denied,
    Expired,
    Consumed,
    Failed,
}

/// Fingerprint over opaque refs and hashes only. No raw identity can enter it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApprovalFingerprint(String);

impl ApprovalFingerprint {
    pub fn new(
        chat_ref: &OpaqueChatRef,
        action_kind: ActionKind,
        bound_target_ref: OpaqueRef,
        canonical_content_hash: &str,
        capability_version: &str,
    ) -> Self {
        let payload = serde_json::json!({
            "bound_target_ref": bound_target_ref,
            "canonical_content_hash": canonical_content_hash,
            "capability_version": capability_version,
            "chat_ref": chat_ref,
            "schema_version": 1,
            "action_kind": action_kind,
        });
        let digest = Sha256::digest(payload.to_string().as_bytes());
        Self(hex(&digest))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub approval_ref: ApprovalRef,
    pub chat_ref: OpaqueChatRef,
    pub action_kind: ActionKind,
    /// Opaque target of the concrete bound action. It is never raw identity.
    pub target_ref: OpaqueRef,
    /// The exact bound action this approval authorises. Stored so an operator
    /// grant can execute it after a restart without reparsing chat text (ADR-0037).
    pub bound_action: BoundAction,
    pub fingerprint: ApprovalFingerprint,
    /// Trusted registry version stamped when the approval was created. Rows
    /// written before versioning default to empty and fail closed.
    #[serde(default)]
    pub capability_version: String,
    pub status: ApprovalStatus,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
}

impl Approval {
    pub fn is_pending(&self, now: Timestamp) -> bool {
        self.status == ApprovalStatus::Pending && now.as_secs() < self.expires_at.as_secs()
    }

    /// Recompute the fingerprint from the stored payload. A stored approval that
    /// no longer matches its own fingerprint is never executable (ADR-0040).
    pub fn expected_fingerprint(&self) -> ApprovalFingerprint {
        ApprovalFingerprint::new(
            &self.chat_ref,
            self.action_kind,
            bound_target_ref(&self.bound_action, &self.chat_ref),
            &canonical_content_hash(&bound_text(&self.bound_action)),
            &self.capability_version,
        )
    }

    pub fn integrity_ok(&self) -> bool {
        !self.capability_version.is_empty()
            && self.target_ref == bound_target_ref(&self.bound_action, &self.chat_ref)
            && self.fingerprint == self.expected_fingerprint()
    }
}

/// The one mapping from a bound action to its approval target.
pub fn bound_target_ref(bound: &BoundAction, chat_ref: &OpaqueChatRef) -> OpaqueRef {
    match bound {
        BoundAction::SendBound {
            reply_to_current: Some(message),
            ..
        } => OpaqueRef::Message(message.clone()),
        BoundAction::ReactBound { target, .. } => OpaqueRef::Message(target.clone()),
        BoundAction::QuestionBound { question_ref, .. } => {
            OpaqueRef::Question(question_ref.clone())
        }
        BoundAction::StateBound {
            mutation: super::StateMutation::RecordModeration { target_ref, .. },
        } => target_ref.clone(),
        _ => OpaqueRef::Chat(chat_ref.clone()),
    }
}

/// The one canonical text input to an approval fingerprint.
pub fn bound_text(bound: &BoundAction) -> String {
    match bound {
        BoundAction::SendBound { text, .. } | BoundAction::QuestionBound { text, .. } => {
            text.value.clone()
        }
        BoundAction::ReactBound { emoji, .. } => emoji.as_str().to_owned(),
        BoundAction::ResearchBound { query, .. } => query.value.clone(),
        BoundAction::StateBound { mutation } => format!("{mutation:?}"),
        BoundAction::NoopBound { reason } => format!("{reason:?}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalPolicy {
    pub expiry_seconds: u32,
}

impl Default for ApprovalPolicy {
    fn default() -> Self {
        Self {
            expiry_seconds: 900,
        }
    }
}

impl ApprovalPolicy {
    /// The only decision function for approval requirement. Config may choose
    /// `reply_requires_approval`; it cannot add other kinds to this table.
    pub fn requires(&self, kind: ActionKind, reply_policy: bool) -> bool {
        match kind {
            ActionKind::ModerateRevoke | ActionKind::ModerateRemove => true,
            ActionKind::Reply => reply_policy,
            ActionKind::React
            | ActionKind::AskQuestion
            | ActionKind::CompleteTopic
            | ActionKind::ModerateWarn
            | ActionKind::Research
            | ActionKind::SendText
            | ActionKind::Answer
            | ActionKind::Clarify => false,
        }
    }

    /// Every reply-equivalent path uses this one lookup. Slash commands do not
    /// bypass it, and chat wording cannot change it.
    pub fn requires_reply(&self, reply_equivalent: bool, reply_policy: bool) -> bool {
        reply_equivalent && reply_policy
    }

    pub fn expires_at(&self, now: Timestamp) -> Timestamp {
        Timestamp::from_secs(now.as_secs() + i64::from(self.expiry_seconds))
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn action_ref(action: &TutorAction) -> ActionRef {
    let payload = serde_json::to_string(action).unwrap_or_default();
    let digest = Sha256::digest(payload.as_bytes());
    ActionRef::from_digest(0, &digest)
}

fn capability_allows(capability: &CapabilityView, kind: ActionKind, action: &TutorAction) -> bool {
    match kind {
        ActionKind::React => {
            capability.can_react
                && match action {
                    TutorAction::React { emoji, .. } => capability.allowed_emojis.contains(emoji),
                    _ => false,
                }
        }
        ActionKind::AskQuestion => capability.can_ask_question,
        ActionKind::CompleteTopic => capability.can_complete_topic,
        ActionKind::ModerateWarn | ActionKind::ModerateRevoke | ActionKind::ModerateRemove => {
            capability.can_request_moderation
        }
        ActionKind::Research => capability.can_research,
        ActionKind::Reply | ActionKind::SendText | ActionKind::Answer | ActionKind::Clarify => {
            capability.can_reply
        }
    }
}

fn refs_resolve(action: &TutorAction, ctx: &ValidationContext) -> bool {
    let evidence_ok = |refs: &[EvidenceRef]| {
        refs.iter()
            .all(|reference| ctx.working_set.evidence.contains(reference))
    };
    match action {
        TutorAction::RequestModeration {
            action, target_ref, ..
        } => {
            let expected = match action {
                ModerationAction::Remove => OpaqueRef::Actor(ctx.actor_ref.clone()),
                ModerationAction::Warn | ModerationAction::Revoke => {
                    OpaqueRef::Message(ctx.current_message_ref.clone())
                }
            };
            *target_ref == expected
        }
        TutorAction::Silence { .. }
        | TutorAction::AskTrackedQuestion { .. }
        | TutorAction::React { .. }
        | TutorAction::CompleteTopic { .. } => true,
        TutorAction::Answer {
            evidence_refs,
            capability_refs,
            topic_refs,
            ..
        } => {
            evidence_ok(evidence_refs)
                && evidence_ok(capability_refs)
                && topic_refs
                    .iter()
                    .all(|topic| ctx.working_set.active_topic.as_ref() == Some(topic))
        }
        TutorAction::Clarify { missing_ref, .. } => matches!(
            missing_ref,
            OpaqueRef::Evidence(reference) if ctx.working_set.evidence.contains(reference)
        ),
        TutorAction::GradeAttempt { item_ref, .. } => evidence_ok(std::slice::from_ref(item_ref)),
        TutorAction::Research { topic_ref, .. } => {
            ctx.working_set.active_topic.as_ref() == Some(topic_ref)
        }
    }
}

/// Deterministic validator. The order is fixed by contract 08 §6.
pub fn validate(action: &TutorAction, ctx: &ValidationContext) -> ValidationResult {
    let deny = |reason| ValidationResult::Denied {
        reason,
        trace_ref: ctx.trace_ref.clone(),
    };

    if !ctx.actor_allowed {
        return deny(ValidationDenyReason::ActorNotAllowed);
    }
    let Some(kind) = action.action_kind() else {
        // Silence is shape-valid and carries no capability, target or approval.
        return ValidationResult::Valid {
            action_ref: action_ref(action),
        };
    };
    if !capability_allows(&ctx.capability, kind, action) {
        return deny(ValidationDenyReason::CapabilityMissing);
    }
    if !refs_resolve(action, ctx) {
        return deny(ValidationDenyReason::RefUnresolved);
    }
    if !evidence_trust_acceptable(action, ctx) {
        return deny(ValidationDenyReason::EvidenceTrustTooLow);
    }
    if ctx.duplicate {
        return deny(ValidationDenyReason::Duplicate);
    }
    if ctx.rate_limited {
        return deny(ValidationDenyReason::RateLimited);
    }
    if matches!(action, TutorAction::React { target_ref, .. } if target_ref != &ctx.current_message_ref)
    {
        return deny(ValidationDenyReason::TargetMismatch);
    }
    let reply_policy = ctx
        .capability
        .approval_required
        .contains(&ActionKind::Reply);
    let approval_required = if ctx.reply_equivalent {
        ApprovalPolicy::default().requires_reply(true, reply_policy)
    } else {
        ApprovalPolicy::default().requires(kind, reply_policy)
    };
    match (approval_required, ctx.approval_state) {
        (false, _) => {}
        (true, ApprovalState::Granted) => {}
        (true, ApprovalState::NotRequired | ApprovalState::Missing) => {
            return deny(ValidationDenyReason::ApprovalRequired);
        }
        (true, ApprovalState::DeniedOrExpired | ApprovalState::Consumed) => {
            return deny(ValidationDenyReason::ApprovalDeniedOrExpired);
        }
    }
    ValidationResult::Valid {
        action_ref: action_ref(action),
    }
}

fn evidence_trust_acceptable(action: &TutorAction, ctx: &ValidationContext) -> bool {
    let refs: Vec<&EvidenceRef> = match action {
        TutorAction::Answer {
            evidence_refs,
            capability_refs,
            ..
        } => evidence_refs.iter().chain(capability_refs.iter()).collect(),
        TutorAction::GradeAttempt { item_ref, .. } => vec![item_ref],
        TutorAction::Clarify {
            missing_ref: OpaqueRef::Evidence(reference),
            ..
        } => vec![reference],
        TutorAction::Clarify { .. } => Vec::new(),
        _ => Vec::new(),
    };
    refs.iter().all(|reference| {
        !ctx.evidence_records.iter().any(|record| {
            record.excerpt.source_ref == OpaqueRef::Evidence((*reference).clone())
                && matches!(
                    record.excerpt.trust,
                    TrustLabel::Receipt | TrustLabel::Presence
                )
        })
    })
}

/// The binder is the only place opaque refs are translated. It never invents a
/// chat or target: everything comes from the verified current observation in
/// `ValidationContext`.
pub fn bind(action: &TutorAction, ctx: &ValidationContext) -> BoundAction {
    match action {
        TutorAction::Silence { reason } => BoundAction::NoopBound { reason: *reason },
        TutorAction::Answer {
            content,
            content_kind,
            ..
        } => {
            let quote = ctx.reply_equivalent
                || matches!(
                    content_kind,
                    super::action::AnswerContentKind::ReferentExplanation
                        | super::action::AnswerContentKind::Correction
                );
            BoundAction::SendBound {
                chat: ctx.chat_ref.clone(),
                reply_to_current: quote.then(|| ctx.current_message_ref.clone()),
                text: content.clone(),
                presentation_done: false,
            }
        }
        TutorAction::Clarify { question, .. } => BoundAction::SendBound {
            chat: ctx.chat_ref.clone(),
            reply_to_current: Some(ctx.current_message_ref.clone()),
            text: question.clone(),
            presentation_done: false,
        },
        TutorAction::React { emoji, .. } => BoundAction::ReactBound {
            chat: ctx.chat_ref.clone(),
            target: ctx.current_message_ref.clone(),
            emoji: emoji.clone(),
        },
        TutorAction::AskTrackedQuestion { question } => BoundAction::QuestionBound {
            chat: ctx.chat_ref.clone(),
            question_ref: ctx
                .working_set
                .open_question
                .clone()
                .unwrap_or_else(|| QuestionRef::new(0, 0)),
            text: question.clone(),
        },
        TutorAction::GradeAttempt { explanation, .. } => BoundAction::SendBound {
            chat: ctx.chat_ref.clone(),
            reply_to_current: Some(ctx.current_message_ref.clone()),
            text: explanation.clone(),
            presentation_done: false,
        },
        TutorAction::Research {
            query, topic_ref, ..
        } => BoundAction::ResearchBound {
            query: query.clone(),
            allowed_sources: vec![super::SourceKind::WebSearch, super::SourceKind::FetchedPage],
            topic_ref: topic_ref.clone(),
        },
        TutorAction::CompleteTopic { topic_ref } => BoundAction::StateBound {
            mutation: StateMutation::CompleteTopic {
                topic_ref: topic_ref.clone(),
            },
        },
        TutorAction::RequestModeration {
            action, target_ref, ..
        } => {
            let digest_payload = serde_json::json!({
                "action": action,
                "target_ref": target_ref,
            })
            .to_string();
            let moderation_ref =
                ModerationRef::from_digest(0, Sha256::digest(digest_payload.as_bytes()).as_slice());
            BoundAction::StateBound {
                mutation: StateMutation::RecordModeration {
                    moderation_ref,
                    action: *action,
                    target_ref: target_ref.clone(),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{Emoji, OpaqueActorRef};

    fn context() -> ValidationContext {
        let chat = OpaqueChatRef::new(1, 1);
        let message = OpaqueMessageRef::new(1, 2);
        let actor = OpaqueActorRef::new(1, 9);
        let evidence = EvidenceRef::new(1, 3);
        let topic = TopicRef::new(1, 4);
        let capability = CapabilityView {
            can_reply: true,
            can_react: true,
            allowed_emojis: vec![Emoji::try_new("👍", &["👍".to_owned()]).unwrap()],
            can_research: true,
            can_ask_question: true,
            can_complete_topic: true,
            can_request_moderation: true,
            approval_required: Vec::new(),
            proof_refs: Vec::new(),
            source_ref: evidence.clone(),
            version: "5:test".to_owned(),
        };
        let mut working_set =
            WorkingSet::from_events(&[], capability.clone(), None, vec![message.clone()]);
        working_set.active_topic = Some(topic);
        working_set.evidence = vec![evidence.clone()];
        ValidationContext {
            actor_allowed: true,
            chat_ref: chat,
            current_message_ref: message,
            actor_ref: actor,
            working_set,
            capability,
            evidence_records: Vec::new(),
            rate_limited: false,
            duplicate: false,
            approval_state: ApprovalState::NotRequired,
            reply_equivalent: false,
            trace_ref: TraceRef::new(1, 5),
        }
    }

    #[test]
    fn binder_replaces_a_stale_react_target_with_current() {
        let ctx = context();
        let action = TutorAction::React {
            emoji: Emoji::try_new("👍", &["👍".to_owned()]).unwrap(),
            target_ref: OpaqueMessageRef::new(9, 9),
        };
        let denied = validate(
            &action,
            &ValidationContext {
                working_set: WorkingSet::from_events(&[], ctx.capability.clone(), None, Vec::new()),
                ..ctx.clone()
            },
        );
        assert_eq!(
            denied,
            ValidationResult::Denied {
                reason: ValidationDenyReason::TargetMismatch,
                trace_ref: ctx.trace_ref.clone(),
            }
        );
        let current = TutorAction::React {
            emoji: Emoji::try_new("👍", &["👍".to_owned()]).unwrap(),
            target_ref: ctx.current_message_ref.clone(),
        };
        let bound = bind(&current, &ctx);
        assert_eq!(
            bound,
            BoundAction::ReactBound {
                chat: ctx.chat_ref.clone(),
                target: ctx.current_message_ref.clone(),
                emoji: Emoji::try_new("👍", &["👍".to_owned()]).unwrap(),
            }
        );
    }

    #[test]
    fn fingerprint_contains_only_opaque_data() {
        let chat = OpaqueChatRef::new(1, 1);
        let target = OpaqueRef::Message(OpaqueMessageRef::new(1, 2));
        let fingerprint = ApprovalFingerprint::new(&chat, ActionKind::Reply, target, "abc", "5:x");
        assert_eq!(fingerprint.as_str().len(), 64);
        assert!(!fingerprint.as_str().contains("chat:"));
    }

    #[test]
    fn approval_policy_is_one_table() {
        let policy = ApprovalPolicy::default();
        assert!(policy.requires(ActionKind::ModerateRevoke, false));
        assert!(policy.requires(ActionKind::Reply, true));
        assert!(!policy.requires(ActionKind::Reply, false));
        assert!(!policy.requires(ActionKind::React, false));
        let _ = OpaqueActorRef::new(1, 1);
        let _ = TrustLabel::DerivedProjection;
    }
}
