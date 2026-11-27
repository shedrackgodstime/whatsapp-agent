//! Append-only trace attempts (contract 08 §11).

use serde::{Deserialize, Serialize};

use super::action::TutorAction;
use super::memory::WorkingSet;
use super::validation::{Approval, BoundAction, ValidationResult};
use super::{
    ActionRef, DeliveryStatus, EvidenceRef, JobRef, OpaqueMessageRef, OpaqueRef,
    ReferentResolution, TraceOutcome,
};
use crate::model::Timestamp;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceAttempt {
    pub attempt: u8,
    pub observation: OpaqueMessageRef,
    pub working_set_refs: Vec<OpaqueRef>,
    pub referent: Option<ReferentResolution>,
    pub action: Option<TutorAction>,
    pub validation: ValidationResult,
    pub approval: Option<Approval>,
    pub bound_action: Option<BoundAction>,
    pub job_ref: Option<JobRef>,
    pub wa_message_id_ref: Option<OpaqueRef>,
    pub delivery_events: Vec<DeliveryStatus>,
    pub correction: Option<EvidenceRef>,
    pub outcome: TraceOutcome,
}

impl TraceAttempt {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        attempt: u8,
        observation: OpaqueMessageRef,
        working_set: &WorkingSet,
        referent: Option<ReferentResolution>,
        action: Option<TutorAction>,
        validation: ValidationResult,
        outcome: TraceOutcome,
    ) -> Self {
        let working_set_refs = working_set
            .observations
            .iter()
            .cloned()
            .map(OpaqueRef::Message)
            .chain(
                working_set
                    .evidence
                    .iter()
                    .cloned()
                    .map(OpaqueRef::Evidence),
            )
            .collect();
        Self {
            attempt,
            observation,
            working_set_refs,
            referent,
            action,
            validation,
            approval: None,
            bound_action: None,
            job_ref: None,
            wa_message_id_ref: None,
            delivery_events: Vec::new(),
            correction: None,
            outcome,
        }
    }

    pub fn action_ref(&self) -> Option<&ActionRef> {
        match &self.validation {
            ValidationResult::Valid { action_ref } => Some(action_ref),
            ValidationResult::Denied { .. } => None,
        }
    }
}

/// A typed, synthetic correlation key for local lifecycle work.
pub fn synthetic_local_id(prefix: &str, ordinal: u64) -> String {
    format!("{prefix}:{ordinal}")
}

/// RFC 3339 creation time for a local trace, without a WhatsApp id.
pub fn trace_observed_at(now: Timestamp) -> Timestamp {
    now
}
