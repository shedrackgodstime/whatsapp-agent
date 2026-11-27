# 0010 — Control plane

- Status: Accepted
- Date: 2026-11-26

## Context

Operators need health, config inspection/editing, topic progress, and a live event
feed, with no Node/Bun toolchain on the VPS.

## Decision

- `wa-web` is an axum adapter. Handlers are thin: deserialize → call domain port →
  serialize. No business logic in handlers.
- Public endpoints: `/health`, `/ready`. `/health` is process liveness only;
  `/ready` validates the active config and calls `StateRepository::ping()` so a
  broken database or bad schema yields `503` instead of a misleading green probe.
  Missing provider credentials are not a readiness failure: the offline rule
  reasoner is a supported mode.
- Token-gated endpoints: `/settings`, `/topics`, `/audit`, `/events` (SSE via
  broadcast), `/approvals`, `/approvals/{id}/approve`, `/approvals/{id}/deny`.
- Every audit fact is also published through the domain `EventPublisher` port:
  decisions, sends, rejections, approvals, reloads, and topic dispatch/block/fail.
  SSE is a live view only; `/audit` remains the system of record.
- Auth is axum middleware; the token comes from the domain `SecretReader` port and
  the env var named in `config.admin.token_env`. A missing token yields `503`, so
  a broken deployment fails closed.
- Approval writes require the displayed fingerprint to be echoed back; the agent
  consumes the approval atomically through `ApprovalPort`.
- Server-rendered HTML will use Askama + HTMX if/when UI is needed; no JS build
  step. `utoipa` can add OpenAPI later.
- Admin listener binds loopback; reach via SSH tunnel or Tailscale.
- Native MCP surface stays in `wa-mcp` and is descriptor-only for now.

## Consequences

- The web crate can be deleted without affecting the agent.
- `GET /audit?limit=N` reads the newest-first audit log through
  `StateRepository::list_audit`. The web crate clamps `limit` to 500 so a probe
  cannot dump an unbounded log.
