# ADR-0043: Generation-scoped trace correlation

- Status: Accepted
- Date: 2026-11-28
- Builds on: [ADR-0035](0035-typed-observation-persistence.md),
  [ADR-0042](0042-prebind-scheduled-chat-refs.md)

## Context

`typed_traces` enforces one header per correlation key. For real inbound
messages the key was only the bridge sequence number. That number is reset by
every process start, while the trace table is durable. After a restart the new
bridge emits sequence `1`, `2`, ... again, and `append_trace` sees a different
`trace_ref` with a previously used correlation sequence. It rejects the
observation as `two traces for one sequence`; the runner reports
`inbound handling failed` and the message produces no reply.

Opaque refs are already process-generation scoped. The durable correlation key
must use the same generation boundary, otherwise a restarted process cannot
observe anything it did not itself create earlier in the same boot.

## Decision

1. `CorrelationKey::InboundSequence` carries both `generation` and `sequence`.
   The generation is read from the observation's own `TraceRef`, never from
   WhatsApp data or group text.
2. Duplicate-trace detection compares the full serialized `correlation_key`,
   not the raw numeric sequence alone. The numeric `correlation_sequence`
   column remains a bounded index hint for `trace_for_sequence`; it is not the
   identity of a correlation.
3. `trace_for_sequence` remains a bounded lookup by sequence. Where multiple
   boots share a number, it returns the newest stored trace first so a lookup
   after restart does not silently select an older boot's header.
4. Existing immutable rows keep their old keys and remain readable history. No
   schema migration is needed because `correlation_key` is already text.
5. The model, chat text, tool results, and approval payloads still cannot name,
   alter, or influence a correlation key or trace ref.

## Consequences

- Inbound messages are accepted again after a restart without clearing the
  durable trace history.
- Trace identity is generation-scoped exactly like chat/message/actor refs. A
  ref from an older boot still fails closed on binding and resolution.
- Tests and in-memory fakes must enforce correlation-key uniqueness rather than
  raw sequence uniqueness.
- Historical ADRs retain their original wording; this ADR amends correlation
  identity only.
