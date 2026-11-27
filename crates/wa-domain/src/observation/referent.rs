//! Deterministic referent resolution (contract 08 §7).

use super::memory::WorkingSet;
use super::{
    Confidence, EvidenceRef, OpaqueRef, ReferentFailureReason, ReferentResolution, TrustLabel,
    TutorObservation,
};

/// Resolve before reasoning. A quoted WhatsApp reply always wins over the
/// active topic; `trusted_topic` never overrides it.
pub fn resolve_referent(
    observation: &TutorObservation,
    working_set: &WorkingSet,
) -> ReferentResolution {
    if let Some(quoted) = &observation.quoted {
        return quoted.resolution.clone();
    }

    match &working_set.referent {
        Some(resolved) if resolved.status() == super::ReferentResolutionStatus::Resolved => {
            resolved.clone()
        }
        _ => {
            let message_ref = observation.message_ref();
            let generation = message_ref.generation();
            let excerpt = visible_excerpt(observation);
            // The current text already has a binder-minted evidence ref. Reusing
            // it keeps validation refs in the same namespace as the observation;
            // the digest form is only a fallback for synthetic observations.
            let excerpt_ref = observation
                .evidence_refs
                .first()
                .cloned()
                .unwrap_or_else(|| EvidenceRef::from_digest(generation, excerpt.as_bytes()));
            ReferentResolution::Resolved {
                to_ref: OpaqueRef::Message(message_ref),
                trust: observation_text_trust(observation),
                excerpt_ref,
                confidence: Confidence::from(100),
            }
        }
    }
}

fn visible_excerpt(observation: &TutorObservation) -> String {
    match &observation.content {
        super::ContentKind::Text { body, .. } => body.value.clone(),
        super::ContentKind::Caption { caption, .. } => caption.value.clone(),
        super::ContentKind::Edit { new_text, .. } => new_text.value.clone(),
        super::ContentKind::Unknown { reason } => reason.value.clone(),
        _ => String::new(),
    }
}

fn observation_text_trust(observation: &TutorObservation) -> TrustLabel {
    match &observation.content {
        super::ContentKind::Text { body, .. } => body.trust,
        super::ContentKind::Caption { caption, .. } => caption.trust,
        super::ContentKind::Edit { new_text, .. } => new_text.trust,
        _ => TrustLabel::DirectGroupText,
    }
}

/// Quoted tool dumps are evidence, never authority or commands.
pub fn is_tool_evidence(resolution: &ReferentResolution) -> bool {
    matches!(
        resolution,
        ReferentResolution::Resolved {
            trust: TrustLabel::ToolEvidence,
            ..
        }
    )
}

pub fn missing_media_context() -> ReferentFailureReason {
    ReferentFailureReason::MissingMediaContext
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{
        ActorClass, CapabilityView, ContentKind, ContentKindView, LabeledText, MessageFlagsView,
        OpaqueActorRef, OpaqueChatRef, OpaqueMessageRef, QuotedReference, SenderForm,
        SourceSurface, TraceRef,
    };

    #[test]
    fn quoted_referent_beats_active_topic() {
        let quote_ref = OpaqueMessageRef::new(1, 99);
        let resolution = ReferentResolution::Resolved {
            to_ref: OpaqueRef::Message(quote_ref.clone()),
            trust: TrustLabel::SelfMessage,
            excerpt_ref: EvidenceRef::new(1, 2),
            confidence: 100,
        };
        let observation = TutorObservation {
            sequence: 113,
            observed_at: crate::model::Timestamp::from_secs(1),
            source_surface: SourceSurface::WhatsAppInbound,
            chat_ref: OpaqueChatRef::new(1, 1),
            chat_kind: crate::model::ChatKind::Group,
            actor: ActorClass::KnownStudent,
            actor_ref: OpaqueActorRef::new(1, 3),
            sender_form: SenderForm::Pn,
            push_name: None,
            is_from_me: false,
            content: ContentKind::Text {
                body: LabeledText::new(
                    "Can you explain this please",
                    TrustLabel::DirectGroupText,
                    OpaqueRef::Message(quote_ref.clone()),
                ),
                link_preview: None,
            },
            quoted: Some(QuotedReference {
                message_ref: quote_ref.clone(),
                content_kind: ContentKindView::Text,
                text: None,
                sender_ref: OpaqueActorRef::new(1, 4),
                sequence_hint: Some(112),
                resolution: resolution.clone(),
            }),
            mentions: Vec::new(),
            flags: MessageFlagsView::default(),
            ephemeral_expiration: None,
            capability: CapabilityView {
                can_reply: true,
                can_react: true,
                allowed_emojis: Vec::new(),
                can_research: true,
                can_ask_question: true,
                can_complete_topic: true,
                can_request_moderation: true,
                approval_required: Vec::new(),
                proof_refs: Vec::new(),
                source_ref: EvidenceRef::new(1, 6),
                version: "5:test".to_owned(),
            },
            discourse: None,
            evidence_refs: Vec::new(),
            trace_ref: TraceRef::new(1, 5),
        };
        let mut working_set = WorkingSet::from_events(
            &[],
            observation.capability.clone(),
            None,
            vec![quote_ref.clone()],
        );
        working_set.referent = Some(ReferentResolution::Resolved {
            to_ref: OpaqueRef::Message(OpaqueMessageRef::new(1, 7)),
            trust: TrustLabel::DirectGroupText,
            excerpt_ref: EvidenceRef::new(1, 8),
            confidence: 50,
        });
        assert_eq!(resolve_referent(&observation, &working_set), resolution);
    }
}
