//! Typed observation capture under config schema v5 (ADR-0036).
//!
//! Every observed event is captured and traced in live mode. `tutor_enabled`
//! only gates outbound side effects elsewhere; it never restores a fallback
//! path or suppresses observation.

use std::sync::Arc;

use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::observation::{TraceMode, TraceOutcome, TraceRecord, TutorObservation};
use wa_domain::ports::ObservationStore;

/// Stores every typed observation with one live-mode trace header.
pub struct ObservationCapture {
    store: Arc<dyn ObservationStore>,
}

impl ObservationCapture {
    /// The settings argument is kept for API compatibility. In v5 it carries
    /// no observation gate, so capture is unconditional.
    pub fn new(_settings: &Settings, store: Arc<dyn ObservationStore>) -> Self {
        Self { store }
    }

    pub fn enabled(&self) -> bool {
        true
    }

    /// Capture one observation and its single live trace header. Observation
    /// alone does not authorize any outbound action.
    pub async fn capture(&self, observation: &TutorObservation) -> PortResult<()> {
        self.store.append_observation(observation).await?;
        self.store
            .append_trace(&TraceRecord::from_observation(
                observation,
                TraceMode::Live,
                TraceOutcome::Silent,
            ))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::config::CURRENT_SCHEMA_VERSION;
    use wa_domain::fakes::{InMemoryState, sample_observation};
    use wa_domain::observation::SourceSurface;

    #[tokio::test]
    async fn v5_capture_writes_an_observation_and_live_trace() {
        let settings = Settings::default();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        let store = Arc::new(InMemoryState::default());
        let capture = ObservationCapture::new(&settings, store.clone());
        assert!(capture.enabled());
        let observation = sample_observation(SourceSurface::WhatsAppInbound, 77);
        capture.capture(&observation).await.expect("v5 capture");
        assert_eq!(
            store
                .observation(&observation.trace_ref, observation.sequence)
                .await
                .expect("observation lookup"),
            Some(observation.clone())
        );
        let trace = store
            .trace(&observation.trace_ref)
            .await
            .expect("trace lookup")
            .expect("trace exists");
        assert_eq!(trace.mode, TraceMode::Live);
        assert_eq!(trace.outcome, TraceOutcome::Silent);
    }

    #[tokio::test]
    async fn tutor_kill_switch_does_not_suppress_observation() {
        let settings = Settings {
            tutor_enabled: false,
            ..Settings::default()
        };
        settings.validate().expect("v5 settings are valid");
        let store = Arc::new(InMemoryState::default());
        let capture = ObservationCapture::new(&settings, store.clone());
        let observation = sample_observation(SourceSurface::PresenceChannel, 78);
        capture
            .capture(&observation)
            .await
            .expect("capture still runs");
        assert_eq!(
            store
                .trace_for_sequence(observation.sequence)
                .await
                .expect("sequence lookup")
                .expect("trace exists")
                .mode,
            TraceMode::Live
        );
    }
}
