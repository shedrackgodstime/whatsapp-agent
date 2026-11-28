# ADR-0042: Pre-bind trusted chats for scheduled sends

- Status: Accepted
- Date: 2026-11-28
- Builds on: [ADR-0036](0036-clean-cutover-and-legacy-retirement.md),
  [ADR-0037](0037-typed-state-and-approval-persistence.md),
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md) §4/§7

## Context

All opaque refs are generation-scoped. `LessonWriter::open_topic` derives a
scheduled send's `OpaqueChatRef` with `chat_ref_for(generation, raw_chat)`, while
the transport's `ActionSink` resolves it only through the binder. The binder
normally learns a chat when an inbound observation arrives.

After a process restart, the new generation produces chat refs that the binder
has not seen yet. A due topic therefore fails closed with
`chat ref is not bound by this transport` and is deferred until someone messages
the group. This makes a fresh scheduled tutorial depend on inbound traffic and
leaves a silent gap after every restart.

The raw chat for a scheduled topic is never model output: it comes from the
trusted allowlist in local configuration and is checked again against the same
allowlist in the scheduler and transport. Pre-binding that exact configured chat
is a transport binding decision, not a new permission source.

## Decision

1. `WhatsAppTransport::start_with_generation` pre-binds every exact entry in
   `Settings.allowed_chats` into the `ObservationBinder` using the same process
   generation as scheduled sends.
2. Pre-binding stores only the raw-to-opaque chat mapping already held by the
   binder. It does not create a message, actor, evidence, or approval binding.
3. The model, group text, topic bodies, and tool results still cannot choose or
   alter a chat binding. Every scheduled send still passes the scheduler
   allowlist check and the transport `resolve_chat` allowlist check.
4. An empty allowlist pre-binds nothing. Because scheduled sends require a bound
   ref, an unrestricted config does not grant unrestricted scheduled sends;
   topics still defer until a verified inbound observation binds the chat. This
   is fail-closed and preserves the existing meaning of an explicit production
   allowlist.

## Consequences

- Scheduled lessons open after a restart without waiting for an inbound message
  when the destination is an exact `allowed_chats` entry.
- The opaque ref namespace remains process-scoped and binder-owned. No raw chat
  value crosses a port boundary, and no legacy fallback is introduced.
- Tests must prove that a configured chat resolves to the scheduled digest ref
  and that no extra chats are bound.
- Historical ADRs retain their original wording; this ADR amends only the
  transport binding step needed by scheduled sends.
