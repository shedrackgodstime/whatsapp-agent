//! Conformance checks for the typed observation store (ADR-0035).

use wa_domain::fakes::sample_observation;
use wa_domain::model::Timestamp;
use wa_domain::observation::{
    ContentKind, CorrelationKey, SourceSurface, TraceMode, TraceOutcome, TraceRecord, TraceRef,
    TutorObservation,
};
use wa_domain::ports::ObservationStore;

/// Both the SQLite and in-memory stores must satisfy this append-only sequence.
pub async fn observation_store_contract<S: ObservationStore>(store: &S) {
    let observation = sample_observation(SourceSurface::WhatsAppInbound, 4242);
    assert_eq!(
        store
            .observation(&observation.trace_ref, observation.sequence)
            .await
            .expect("initial lookup"),
        None,
        "observation must start absent"
    );

    store
        .append_observation(&observation)
        .await
        .expect("append observation");
    store
        .append_observation(&observation)
        .await
        .expect("repeating an immutable observation is a no-op");
    let stored = store
        .observation(&observation.trace_ref, observation.sequence)
        .await
        .expect("stored lookup")
        .expect("stored observation");
    assert_eq!(stored, observation, "observation round-trips exactly");

    let payload = serde_json::to_string(&stored).expect("serializable observation");
    assert!(
        !payload.contains("s.whatsapp.net"),
        "no raw JID may be stored"
    );
    assert!(!payload.contains("RAW_"), "no raw sentinel may be stored");

    let mut conflicting = observation.clone();
    if let ContentKind::Text { body, .. } = &mut conflicting.content {
        body.value = "changed after append".to_owned();
    }
    assert!(
        store.append_observation(&conflicting).await.is_err(),
        "an existing observation must never be rewritten"
    );

    let trace =
        TraceRecord::from_observation(&observation, TraceMode::Shadow, TraceOutcome::Silent);
    assert_eq!(
        store
            .trace(&trace.trace_ref)
            .await
            .expect("initial trace lookup"),
        None,
        "trace must start absent"
    );
    store.append_trace(&trace).await.expect("append trace");
    store
        .append_trace(&trace)
        .await
        .expect("repeating a trace is a no-op");
    assert_eq!(
        store.trace(&trace.trace_ref).await.expect("trace lookup"),
        Some(trace.clone())
    );
    assert_eq!(
        store
            .trace_for_sequence(4242)
            .await
            .expect("sequence lookup"),
        Some(trace.clone()),
        "one trace per inbound sequence"
    );

    let mut changed_trace = trace.clone();
    changed_trace.outcome = TraceOutcome::Denied;
    assert!(
        store.append_trace(&changed_trace).await.is_err(),
        "a trace header must never be rewritten"
    );
    let competing = TraceRecord {
        trace_ref: TraceRef::new(1, 9_999),
        ..trace.clone()
    };
    assert!(
        store.append_trace(&competing).await.is_err(),
        "a second trace must not share one correlation key"
    );

    let next_boot = TraceRecord {
        trace_ref: TraceRef::new(2, 4242),
        correlation_key: CorrelationKey::InboundSequence {
            generation: 2,
            sequence: 4242,
        },
        created_at: Timestamp::from_secs(trace.created_at.as_secs() + 1),
        ..trace.clone()
    };
    store
        .append_trace(&next_boot)
        .await
        .expect("a new generation may reuse a numeric sequence");
    assert_eq!(
        store
            .trace_for_sequence(4242)
            .await
            .expect("newest sequence lookup"),
        Some(next_boot),
        "sequence lookup returns the newest stored generation"
    );

    let presence = sample_observation(SourceSurface::PresenceChannel, u64::MAX - 1);
    let presence_trace =
        TraceRecord::from_observation(&presence, TraceMode::Shadow, TraceOutcome::Silent);
    store
        .append_trace(&presence_trace)
        .await
        .expect("append synthetic trace");
    assert_eq!(
        store
            .trace_for_sequence(presence.sequence)
            .await
            .expect("synthetic sequence lookup"),
        Some(presence_trace),
        "synthetic events use the same trace shape"
    );

    // Keep the typed value in scope so a future refactor cannot drop the round
    // trip assertion above without changing this helper.
    let _: TutorObservation = stored;
}
