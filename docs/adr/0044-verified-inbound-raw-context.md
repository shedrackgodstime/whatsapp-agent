# ADR-0044: Verified inbound raw context

- Status: Accepted
- Date: 2026-11-28
- Builds on: [ADR-0033](0033-observation-action-architecture.md),
  [ADR-0035](0035-typed-observation-persistence.md),
  [ADR-0039](0039-typed-evidence-envelope.md),
  [ADR-0042](0042-prebind-scheduled-chat-refs.md),
  [ADR-0043](0043-generation-scoped-trace-correlation.md)

## Context

`ObservedEvent` pairs a model-safe `TutorObservation` with a trusted `RawContext`
for use-case state and transport binding. The live adapter briefly built the
inbound `RawContext` from synthetic local ids (`local:inbound:<sequence>`) while
the typed observation correctly carried opaque refs bound to the real WhatsApp
chat and message.

That split broke the trusted keys the runner relies on:

- the chat allowlist compares `RawContext::chat` with exact configured group
  JIDs;
- duplicate suppression and `mark_seen` key on `RawContext::message`;
- evidence, typed session events, rate limits, audit records and operator reply
  checks key on `RawContext::chat` or `RawContext::sender`.

A synthetic inbound context therefore makes a real inbound message either a
policy denial or a state-key mismatch even though the typed observation is well
formed. It also makes deduplication depend on a process-local sequence instead of
the transport-verified stanza id. Synthetic context is correct only for surfaces
that have no verified WhatsApp identity, such as presence and outbound status.

## Decision

1. For live inbound events, `RawContext` carries the transport-verified chat JID,
   stanza id, and resolved sender (falling back to the raw sender when the
   resolved value is absent). Missing or whitespace-only values are rejected at
   the port before an observation is emitted; rejection errors do not echo the
   raw value.
2. `RawContext` remains a trusted use-case/transport key. It is never placed in
   `TutorObservation`, prompts, model-visible traces, evidence excerpts, or
   outward text. Group text still cannot name a chat, sender, target, approval,
   model route, or permission.
3. Synthetic local ids remain limited to surfaces without a verified inbound
   identity: presence, outbound status and unclassified bridge events. The
   synthetic namespace no longer accepts `"inbound"`.
4. The opaque refs in `TutorObservation` continue to be generation-scoped and
   binder-owned. Raw identity is used only for exact trusted comparisons and
   durable state keys; it is not a new capability for the model.
5. No schema migration is required. Existing durable `seen_messages` rows keyed
   by real stanza ids remain the intended identity space.

## Consequences

- A real inbound reply in an allowlisted group reaches the authority path with
  the correct chat, message and sender keys.
- Duplicate suppression follows the WhatsApp message id across restarts rather
  than a process-local sequence.
- Synthetic ids can no longer be mistaken for an inbound identity.
- Tests assert both halves of the boundary: the real raw triple survives in
  `RawContext`, while no raw identity appears in the serialized typed
  observation.
- This ADR changes binding and trust identity only. The 08:14 WAT capability
  answer and `/react 👍` behavior are unchanged.
