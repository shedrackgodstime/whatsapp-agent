# 0003 — Domain purity and ports

- Status: Accepted
- Date: 2026-11-26

## Context

If the core knows about axum, SQL, rig, or the WhatsApp bridge, swapping any of
them ripples through everything.

## Decision

`wa-domain` depends only on `serde`, `serde_json`, `thiserror`, and `async_trait`.
It owns all entities, the `Decision` enum, pure policy functions, and narrow port
traits. Adapters implement ports; the domain never imports adapters.

Ports are object-safe via `async_trait` so `wa-app` can inject `Arc<dyn Port>` at
runtime (see ADR-0011).

## Consequences

- Business rules are testable with zero infrastructure.
- Port additions are compile-visible across every adapter.
- Dynamic dispatch cost accepted for wiring flexibility.
