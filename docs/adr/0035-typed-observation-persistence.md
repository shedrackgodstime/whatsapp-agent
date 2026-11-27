# 0035 — Typed observation and trace persistence

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0033](0033-observation-action-architecture.md),
  [0034](0034-redesign-flag-dependency-semantics.md),
  [`06-migration-plan.md`](../redesign/06-migration-plan.md) Phase 1,
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md) §§1–3, 11–13

## Context

Phase 1 produces typed `TutorObservation` values in `wa-whatsapp`, but the
contract leaves the persistence shape unspecified. The migration plan requires
`wa-state` to add a backward-compatible typed observation/trace store and
`wa-agent` to accept observations alongside `Inbound` behind a gate. Choosing
SQL columns, a port, and gate semantics in code would be a new schema and trust
decision, so it is recorded here before implementation.

The store must not become a second perception boundary. Raw chat, message,
sender and JID values stay in the transport binder; only opaque refs and
labeled text may be persisted. No live reasoning path may change in this phase.

## Decision

### 1. Separate port

Add a new domain port `ObservationStore`, not new required methods on
`StateRepository`. It has five narrow operations:

```text
append_observation(&TutorObservation) -> PortResult<()>
observation(&TraceRef, sequence: u64) -> PortResult<Option<TutorObservation>>
append_trace(&TraceRecord) -> PortResult<()>
trace(&TraceRef) -> PortResult<Option<TraceRecord>>
trace_for_sequence(sequence: u64) -> PortResult<Option<TraceRecord>>
```

`SqliteState` and the domain `InMemoryState` implement it. `wa-contracts` gets
one `observation_store_contract` helper that both implementations must pass.

### 2. Backward-compatible migration 0005

Add two append-only tables. No existing table or column changes.

```sql
typed_observations(
    trace_ref TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    source_surface TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (trace_ref, sequence, source_surface)
)

typed_traces(
    trace_ref TEXT PRIMARY KEY,
    correlation_key TEXT NOT NULL,
    correlation_kind TEXT NOT NULL,
    correlation_sequence INTEGER,
    source_surface TEXT NOT NULL,
    mode TEXT NOT NULL,
    outcome TEXT NOT NULL,
    created_at INTEGER NOT NULL
)
```

`payload` is canonical JSON of `TutorObservation`. It contains labeled text,
opaque refs and typed enums only. `correlation_key` is canonical JSON of
`CorrelationKey`; `correlation_kind` and `correlation_sequence` are indexed
projections used for deterministic lookup, never authority for identity.

Appending the same immutable value twice is a no-op. Appending a different
value under the same key is rejected with `PortError::Invalid`. No delete or
update API exists in Phase 1. Ninety-day compaction remains a later lifecycle
phase and needs its own decision before any pruning code is written.

### 3. Trace headers

`TraceRecord::from_observation(observation, mode, outcome)` is the only Phase 1
constructor. For `SourceSurface::WhatsAppInbound`, the correlation key is
`InboundSequence { sequence }`. For presence, outbound status, scheduler,
admin, or control-parser observations, the key is `Synthetic` with a typed
namespace local id (`presence:<sequence>`, `outbound:<sequence>`, etc.) and the
observation's `observed_at`. The trace ref comes from the observation; no new
ref type is introduced. Phase 1 writes only headers with outcome `Silent`,
because no action phase is active yet.

### 4. Agent gate

`wa-agent` gets an `ObservationCapture` service built from the trusted config
snapshot and an `Arc<dyn ObservationStore>`.

- `observation = legacy`: capture is a no-op; the live `Inbound` path is unchanged.
- `observation = shadow`: capture stores the typed observation and its
  `TraceMode::Shadow` header. This is a local append-only fact, not an outbound
  side effect.
- `observation = active`: capture stores the same shape with `TraceMode::Live`.
  Text still flows through the legacy reasoner until the later memory, action,
  driver and trace gates are active; observation alone never selects a task or
  sends a message.

The gate never reads WhatsApp text and cannot be changed by a chat command.

### 5. Conformance and privacy

The shared contract test asserts duplicate safety, conflicting append rejection,
round-trip equality, one trace per correlation sequence, and that a sentinel raw
JID/message id/sender never appears in the stored payload. Transport fixture
tests remain the only place raw values exist.

## Consequences

- The live build keeps its current behavior; all new code is gated or test-only.
- A future phase can add `TraceAttempt` rows without changing the trace key.
- No raw identity is written to disk by the typed path.
- A rejected append is an operator-visible error, never a silent overwrite.

## Alternatives considered

- **Add methods to `StateRepository`.** Rejected: it would force every existing
  adapter and fake to implement Phase 1 storage before any typed code exists.
- **Persist the opaque↔raw binder map.** Rejected: that map is transport-scoped
  and process-generation-bound; persisting it would create stale raw identity.
- **Reuse `audit` for traces.** Rejected: audit prose is a projection of traces,
  not the source of truth (contract 08 §11).
