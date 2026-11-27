# 0016 — Stable transport build

- Status: Accepted
- Date: 2026-11-26

## Context

The VPS runs a stable Rust toolchain (pinned 1.97.1 in `rust-toolchain.toml`).
The pinned `whatsapp-rust` revision enables a `simd` feature whose low-level
crates start with `#![feature(portable_simd)]`, which fails on stable with
`error[E0554]`. This blocked `wa-whatsapp --features live` before any agent code
ran.

## Decision

- In `whatsrust/Cargo.toml`, drop `simd` from the `whatsapp-rust` feature list and
  set `default-features = false` on `wacore` and `wacore-binary`.
- Keep the same git revision of the protocol crates. No Signal/Noise, queue,
  dedup, or group code is modified.
- Verify with `cargo check -p wa-whatsapp --features live` and the full
  `--all-features` workspace checks on the pinned stable toolchain.

## Consequences

- Performance-sensitive binary parsing loses the SIMD path. Correctness and
  stable deployability take priority; benchmark before re-enabling it behind a
  nightly-only feature.
- A future upstream revision that makes SIMD stable-compatible can be adopted by
  a dependency bump plus an ADR superseding this one.
