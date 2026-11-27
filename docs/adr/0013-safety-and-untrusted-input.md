# 0013 — Safety and untrusted input

- Status: Accepted (gaps closed; residual risks listed)
- Date: 2026-11-26

## Context

We saw a real prompt-injection attempt in the JAMB group. Group text must never
become an instruction, and destructive actions must not auto-run.

## Decision

- Screen before reasoner: injection markers, allowlist, self-owned, duplicate.
- `Decision` is the only thing a model can produce; there is no "call arbitrary
  tool" path.
- Destructive decisions are persisted as `ApprovalRequest` with an argument
  fingerprint bound to the verified chat. They do not execute until approved.
- Every decision, rejection, send, and approval transition is audited through
  `StateRepository`.
- Admin routes require a bearer token resolved via `SecretReader`; missing token
  means `503`, not an open API.
- `config.limits.max_messages_per_minute` drives a per-chat+sender sliding window;
  `Agent` serializes work per chat.
- `whatsapp.db` history is not a source of truth for deleted messages.

## Gaps closed

- Auth middleware on `/settings`, `/topics`, `/audit`, `/events`, `/approvals`.
- Rate-limit counters from `config.limits`.
- Consuming persisted approvals with fingerprint-bound, single-use transitions.
- Per-chat serialization with a keyed async lock.

## Residual risks

- Rate limits are per process; multi-replica deployments need a shared limiter.
- The in-process limiter caps tracked `chat:sender` keys, reclaims fully expired
  windows, and denies unknown keys while full. An untrusted sender cannot grow
  memory without bound by varying identifiers.
- `max_tool_calls_per_turn` is declarative only: the current wire produces one
  action per turn, so there is no loop to cap. Revisit if a tool loop is added.
- `GET /audit` is token-gated and bounded to 500 rows per request; audit rows
  contain decision details but no message bodies or secrets.
- Live transport is opt-in. A copied session DB authenticates but conflicts with
  the original bridge at WhatsApp level; full inbound validation still needs a
  dedicated session or a maintenance window (ADR-0017).

## Consequences

- Some legitimate messages will be rejected; false positives go to the audit log.
- Adding a new tool requires an explicit approval classification.
- A wrong fingerprint or replayed approval fails closed rather than acting.
- If an approved action fails while executing, the approval is still spent but an
  `approval.failed` audit row explains that the action did not run.
