# 0002 — Workspace and crate boundaries

- Status: Accepted
- Date: 2026-11-26

## Context

We need independent compilation, testing, and removal of each capability. A single
crate with folders does not enforce anything.

## Decision

Use a Cargo workspace with all crates flat under `crates/`. One crate per
replaceable capability: domain, use case, config, state, llm, whatsapp, scheduler,
web, mcp, app, contracts. Shared dependency versions live in
`[workspace.dependencies]`; members use `workspace = true`.

## Consequences

- `cargo test -p wa-llm` works without a database or WhatsApp session.
- Removing a capability is deleting a member plus its wiring.
- More manifests and more explicit dependencies.
