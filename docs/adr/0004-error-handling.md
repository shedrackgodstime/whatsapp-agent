# 0004 — Error handling per layer

- Status: Accepted
- Date: 2026-11-26

## Context

Leaking `rusqlite::Error` or `figment::Error` into the agent would make adapters
impossible to replace.

## Decision

- Every library crate declares its own `thiserror` enum.
- The only error crossing a port is `wa_domain::PortError`.
- Adapters map backend errors into `PortError::Backend/Invalid/Unavailable`.
- `anyhow` is used only in `wa-app::main`.
- No `unwrap`/`expect` in library code; tests are exempt.
- HTTP status mapping happens only in `wa-web`.

## Consequences

- Error text may lose backend detail at the boundary; log it in the adapter.
- Adding a new error variant to `PortError` is a major change.
