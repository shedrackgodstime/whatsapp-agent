//! Side-effect-free transport used by offline tests and composition.
//!
//! It exposes the typed perception/action ports so the one typed path can be
//! composed without a live bridge. No raw WhatsApp identity is generated or
//! stored here.

use std::sync::Mutex;

use async_trait::async_trait;
use wa_domain::observation::{
    BoundAction, JobRef, OpaqueChatRef, QueueStatus, StateMutation, chat_ref_for,
};
use wa_domain::ports::{ActionSink, Delivery, ObservationStream, ObservedEvent};
use wa_domain::{PortError, PortResult};

#[derive(Debug, Default)]
struct Inner {
    observations: Vec<ObservedEvent>,
    actions: Vec<BoundAction>,
    generated: u64,
}

#[derive(Debug, Default)]
pub struct DryRunTransport {
    inner: Mutex<Inner>,
    generation: u64,
}

impl DryRunTransport {
    /// Build an offline transport with the same process-scoped generation as
    /// the live transport and the use case.
    pub fn with_generation(generation: u64) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            generation,
        }
    }

    /// The generation used for deterministic chat refs.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Bind a trusted raw chat to the same opaque ref the use case derives
    /// with `wa_domain::observation::chat_ref_for`.
    pub fn chat_ref(&self, raw_chat: &str) -> OpaqueChatRef {
        chat_ref_for(self.generation, raw_chat)
    }

    /// Push a typed observation for offline composition of the one typed path.
    pub fn inject_observation(&self, event: ObservedEvent) {
        self.inner
            .lock()
            .expect("transport mutex")
            .observations
            .push(event);
    }

    /// Typed events not yet consumed through `ObservationStream::next`.
    pub fn observations(&self) -> Vec<ObservedEvent> {
        self.inner
            .lock()
            .expect("transport mutex")
            .observations
            .clone()
    }

    /// Every bound action accepted by `ActionSink::execute`, in order.
    pub fn actions(&self) -> Vec<BoundAction> {
        self.inner.lock().expect("transport mutex").actions.clone()
    }
}

#[async_trait]
impl ObservationStream for DryRunTransport {
    async fn next(&self) -> PortResult<ObservedEvent> {
        self.inner
            .lock()
            .expect("transport mutex")
            .observations
            .pop()
            .ok_or_else(|| PortError::Unavailable("no queued typed observation".to_owned()))
    }
}

#[async_trait]
impl ActionSink for DryRunTransport {
    async fn execute(&self, action: &BoundAction) -> PortResult<Delivery> {
        let transport_action = matches!(
            action,
            BoundAction::SendBound { .. }
                | BoundAction::ReactBound { .. }
                | BoundAction::QuestionBound { .. }
                | BoundAction::StateBound {
                    mutation: StateMutation::RecordModeration { .. },
                    ..
                }
        );
        if !transport_action {
            let kind = match action {
                BoundAction::ResearchBound { .. } => "research",
                BoundAction::NoopBound { .. } => "noop",
                BoundAction::StateBound {
                    mutation: StateMutation::CompleteTopic { .. },
                } => "complete_topic",
                _ => "state",
            };
            return Err(PortError::Invalid(format!(
                "{kind} action is not a WhatsApp transport send"
            )));
        }
        // Moderation actions are recorded here; only the live transport maps
        // approved revoke/remove to destructive bridge operations.
        let mut inner = self.inner.lock().expect("transport mutex");
        inner.actions.push(action.clone());
        inner.generated = inner.generated.wrapping_add(1);
        Ok(Delivery {
            job_ref: Some(JobRef::new(0, inner.generated)),
            wa_message_id_ref: None,
            status: QueueStatus::Queued,
        })
    }
}
