# ADR-0037: Typed state and approval persistence

- Status: Accepted
- Date: 2026-11-27
- Amends: ADR-0035, ADR-0036, `docs/redesign/08-type-and-policy-schemas.md` §5/§6/§11

## Context

ADR-0035 introduced append-only `TutorObservation` and trace headers. ADR-0036
requires the final codebase to have one typed path, with durable fingerprint-bound
approvals and no legacy fallback. The observation store alone cannot carry the
working set, evidence, reply policy state, topic bindings, or the concrete bound
action that an approval authorises. Rebuilding any of those from prose `SessionSummary`
or `[R1]` tool text would reopen the legacy trust gaps the redesign closes.

## Decision

### 1. One typed state repository

`wa-domain::ports::TypedStateRepository` is the only durable use-case repository
on the typed path. It owns:

- deduplication keys and `ObservedEvent` marks;
- append-only `TypedSessionEvent` facts;
- typed `EvidenceRecord`s keyed by opaque `EvidenceRef`;
- the last fresh-line timestamp per chat;
- operator-authored topics, audit events, and fingerprint-bound typed approvals.

The repository accepts raw `ChatId`/`MessageId` only as trusted local keys. No raw
identity is model-visible and no prose summary is a source of truth.

### 2. Migration 0006

`wa-state/migrations/0006_typed_state.sql` adds append-only tables for typed
events, typed evidence, fresh-line timestamps, typed approvals, and typed trace
attempts. Migration 0005 remains immutable. Conflict on an opaque content key is
an error; an identical append is a no-op. Approval transitions are atomic
read-modify-write checks under the SQLite connection lock and require an exact
fingerprint match.

### 3. Approval carries its concrete bound action

`Approval` gains `target_ref: OpaqueRef` and `bound_action: BoundAction`. The
target is the same opaque ref that the validator and binder used. The bound
action is stored as part of the approval payload so an operator approval can
execute exactly the action that was gated, including after a process restart.
The fingerprint still covers the opaque chat ref, action kind, bound target,
canonical content hash, and capability version. No raw chat, message, actor, JID,
permission, or bridge operation is stored in the approval.

### 4. Topic ref mapping

`wa_domain::observation::topic_ref_for(&SkillId) -> TopicRef` is the single
deterministic mapping from a trusted operator topic id to its model-visible
opaque ref. It uses a content digest; the raw skill id never enters a prompt,
trace, or approval.

### 5. Trace attempts

`ObservationStore::append_attempt` appends one `TraceAttempt` to the one trace
for a correlation key. `TraceRecord::attempts` is loaded from the typed attempt
table. Attempts are never rewritten, and a conflicting attempt for the same
ordinal is rejected.

## Consequences

- The typed agent can replay an approval without reparsing group text or trusting
  model-supplied identifiers.
- The legacy prose session, `[R1]` tool result, and raw identity approval path
  remain forbidden on the typed path and are removed at final cutover.
- `wa-state` and the in-memory fake implement the same typed contracts, so parity
  tests can run without SQLite or a live bridge.
- New trust-relevant fields must still get a new ADR; this record only covers the
  typed state and approval payload defined above.
