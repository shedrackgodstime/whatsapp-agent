//! Phase 1 observation gate (ADR-0035).
//!
//! This accepts a typed `TutorObservation` alongside the legacy `Inbound` path.
//! It never replaces a reasoner input, selects a task, or sends anything. The
//! live `Agent` is intentionally left on the legacy path until later gates are
//! active, so adding this service changes no live behavior.

use std::sync::Arc;

use wa_domain::PortResult;
use wa_domain::config::{RedesignPhase, Settings};
use wa_domain::observation::{TraceMode, TraceOutcome, TraceRecord, TutorObservation};
use wa_domain::ports::ObservationStore;

/// Stores typed observations when the trusted config gate is not `legacy`.
pub struct ObservationCapture {
    phase: RedesignPhase,
    store: Arc<dyn ObservationStore>,
}

impl ObservationCapture {
    pub fn new(settings: &Settings, store: Arc<dyn ObservationStore>) -> Self {
        Self {
            phase: settings.redesign.observation,
            store,
        }
    }

    pub fn phase(&self) -> RedesignPhase {
        self.phase
    }

    pub fn enabled(&self) -> bool {
        !self.phase.is_legacy()
    }

    /// Capture one observation and its single Phase 1 trace header.
    ///
    /// `shadow` and `active` both persist local append-only facts. Only `active`
    /// marks a live-mode trace, and observation alone does not authorize any
    /// outbound action.
    pub async fn capture(&self, observation: &TutorObservation) -> PortResult<()> {
        if !self.enabled() {
            return Ok(());
        }
        self.store.append_observation(observation).await?;
        let mode = if self.phase.is_active() {
            TraceMode::Live
        } else {
            TraceMode::Shadow
        };
        self.store
            .append_trace(&TraceRecord::from_observation(
                observation,
                mode,
                TraceOutcome::Silent,
            ))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::fakes::{InMemoryState, sample_observation};
    use wa_domain::observation::SourceSurface;

    fn settings(phase: RedesignPhase) -> Settings {
        let mut settings = Settings::default();
        settings.redesign.observation = phase;
        settings
    }

    #[tokio::test]
    async fn legacy_gate_captures_nothing() {
        let store = Arc::new(InMemoryState::default());
        let capture = ObservationCapture::new(&settings(RedesignPhase::Legacy), store.clone());
        let observation = sample_observation(SourceSurface::WhatsAppInbound, 77);
        capture.capture(&observation).await.expect("legacy no-op");
        assert_eq!(
            store
                .trace(&observation.trace_ref)
                .await
                .expect("trace lookup"),
            None
        );
    }

    #[tokio::test]
    async fn shadow_gate_writes_a_shadow_trace() {
        let store = Arc::new(InMemoryState::default());
        let capture = ObservationCapture::new(&settings(RedesignPhase::Shadow), store.clone());
        let observation = sample_observation(SourceSurface::WhatsAppInbound, 78);
        capture.capture(&observation).await.expect("shadow capture");
        let trace = store
            .trace(&observation.trace_ref)
            .await
            .expect("trace lookup")
            .expect("trace exists");
        assert_eq!(trace.mode, TraceMode::Shadow);
        assert_eq!(trace.outcome, TraceOutcome::Silent);
        assert_eq!(
            store
                .observation(&observation.trace_ref, observation.sequence)
                .await
                .expect("observation lookup"),
            Some(observation)
        );
    }

    #[tokio::test]
    async fn active_gate_marks_the_trace_live() {
        let store = Arc::new(InMemoryState::default());
        let mut config = settings(RedesignPhase::Active);
        // Valid dependency chain; observation alone still sends nothing.
        config.redesign.memory = RedesignPhase::Active;
        config.redesign.actions = RedesignPhase::Active;
        config.redesign.driver = RedesignPhase::Active;
        config.redesign.trace = RedesignPhase::Active;
        config.validate().expect("valid active chain");
        let capture = ObservationCapture::new(&config, store.clone());
        let observation = sample_observation(SourceSurface::PresenceChannel, 79);
        capture.capture(&observation).await.expect("active capture");
        let trace = store
            .trace_for_sequence(observation.sequence)
            .await
            .expect("sequence lookup")
            .expect("trace exists");
        assert_eq!(trace.mode, TraceMode::Live);
        assert_eq!(trace.outcome, TraceOutcome::Silent);
    }
}
