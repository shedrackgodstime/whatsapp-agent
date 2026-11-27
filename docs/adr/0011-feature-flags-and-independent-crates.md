# 0011 — Feature flags and independent crates

- Status: Accepted
- Date: 2026-11-26

## Context

Every crate must compile and test on its own, and adapters must be swappable at
runtime by the composition root.

## Decision

- Capabilities are Cargo features: `wa-llm/rig`, `wa-llm/echo`, `wa-llm/rule`,
  `wa-whatsapp/dry-run`, `wa-state/sqlite`, `wa-state/memory`,
  `wa-config/file`, `wa-scheduler/interval`, `wa-app/rig`.
- Optional dependencies use `dep:` syntax. `wa-llm`'s default stays offline;
  `wa-app` defaults to `rig` for production, and `--no-default-features` gives a
  fully offline binary.
- CI checks `--all-features` and `--no-default-features`.
- Ports are `async_trait` object-safe traits wired as `Arc<dyn Port>` in `wa-app`.
  This chooses runtime flexibility over static-dispatch performance.

## Consequences

- A crate with no features enabled still compiles (empty adapter set).
- `dyn` dispatch and heap allocation on every port call; acceptable for a message
  agent where network/LLM latency dominates.
