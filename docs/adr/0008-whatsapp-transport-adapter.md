# 0008 — WhatsApp transport adapter

- Status: Accepted (live adapter implemented, opt-in)
- Date: 2026-11-26

## Context

`whatsrust` already solves pairing, reconnect, dedup, durable outbound queue,
group admin, receipts, and admin revoke. Rewriting it would be the expensive
mistake. But the agent must not depend on it directly.

## Decision

- `wa-whatsapp` is the only crate that may import `whatsrust`.
- `live.rs` wraps `WhatsAppBridge::start(...)` and implements `InboundStream`,
  `MessageSink`, `ScheduleSink`, `GroupReader`, and `GroupMutator` behind exactly
  those domain ports. No whatsrust type crosses a port boundary.
- Inbound mapping accepts text/caption only. Reactions, polls, receipts, and
  media without a caption are dropped before the reasoner sees them.
- Sends use `enqueue_op` / `enqueue_op_at` with `TextPayload`, so the bridge's
  pacing, retry, and durable queue remain the single source of delivery truth.
- Revoke delegates to `WhatsAppBridge::revoke_message`, which resolves the
  original sender from the whatsrust store and uses admin revoke for groups.
- `DryRunTransport` remains the default implementation and keeps every crate
  runnable without a paired session. The live adapter is opt-in via
  `wa-app --features live`; the default build has no session or network sends.
- Live bridge settings come from schema v3 `[whatsapp]`; group mutations remain
  behind the approval gate in the agent use case.
- `wa-app --example live_observe --features live` is an observe-only validation
  binary: it pairs a fresh session and logs inbound text but never constructs the
  agent, a sink, the scheduler, or the approval port. It therefore has no send
  path and is the safe way to verify pairing and inbound delivery.
- Per-participant results of group add/remove still need verification with
  `get_group_info`; the low-level API discards per-participant status.

## Consequences

- Live transport landed without touching reasoning/policy/web code.
- Enabling live requires a real pairing/session check and an explicit build flag.
  That check is now done with a dedicated linked session: pairing, authentication,
  offline sync, and inbound text from groups and DMs all worked while the original
  bridge stayed up. No outbound send, approval, or read receipt was produced.
- Local DB history retains revoked rows; it is not a deletion-state source.
- Multi-account still requires one process/DB per account.
- Stable builds require the `simd` fix recorded in ADR-0016.
- Only one process may own a linked device; copying the DB does not create a new
  WhatsApp client identity (ADR-0017).
