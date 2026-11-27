# 0012 — Toolchain and CI enforcement

- Status: Accepted
- Date: 2026-11-26

## Context

Boundaries that are only conventions decay. We need mechanical enforcement.

## Decision

- `rust-toolchain.toml` pins 1.97.1 (matches rig-core MSRV 1.97.1).
- Edition 2024, `rust-version = "1.97"`, `Cargo.lock` committed.
- `[workspace.lints]`: `unsafe_code = forbid`, `rust_2018_idioms = warn`,
  clippy `all = warn`.
- CI commands: `fmt --check`, `clippy --workspace --all-targets --all-features -- -D warnings`,
  `test --workspace --all-features`, `check --workspace --all-targets --no-default-features`,
  `./scripts/check-independent.sh` (per-crate checks + `cargo tree -p wa-domain`
  purity check), `cargo audit`.
- The live transport must compile on stable; the `simd` compatibility fix is
  recorded in ADR-0016.

## Consequences

- Local nightly users still get the pinned toolchain in this directory.
- Raising MSRV is a minor release, documented in CHANGELOG.
