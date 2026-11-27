# Contributing

## Setup

```bash
rustup show                       # rust-toolchain.toml pins 1.97.1
cargo check --workspace
cargo test --workspace --all-features
```

## Before you write code

1. Read [docs/CHANGE-PLAYBOOK.md](docs/CHANGE-PLAYBOOK.md) and locate your change.
2. If the change crosses a boundary in the "Does not touch" column, **stop** and
   write an ADR proposing the boundary fix first.
3. If you are introducing a new boundary, add `docs/adr/NNNN-*.md` in the same PR.

## Per-PR checklist

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace --all-features`
- [ ] `cargo check --workspace --no-default-features`
- [ ] `cargo tree -p wa-domain` still shows no framework/driver crates
- [ ] New adapter passes the shared conformance suite in `wa-contracts`
- [ ] New public type uses newtypes for IDs and `#[non_exhaustive]` where evolvable
- [ ] Errors: `thiserror` in libraries, `anyhow` only in `wa-app`
- [ ] No `unwrap`/`expect` in library code (tests are exempt)
- [ ] No global mutable state; dependencies injected through constructors
- [ ] Config changes update `schema_version` and include a migration note
- [ ] Docs updated: README/ARCHITECTURE/ADR as appropriate

## Testing tiers

| Tier | Where | Rules |
|---|---|---|
| Domain unit | `wa-domain/src/*` | Pure, no tokio runtime, no IO |
| Contract | `wa-contracts` + each adapter's `tests/contract.rs` | Same suite for real and fake |
| Use case | `wa-agent/tests/flow.rs` | In-memory ports only |
| Integration | `wa-app` (manual/smoke) | Dry-run, no network |

## Style rules

- Follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html).
- Prefer concrete types → generics → `dyn Trait` (Microsoft M-DI-HIERARCHY).
- `From`/`TryFrom`/`AsRef`; never implement `Into`/`TryInto` directly.
- Feature flags map to optional dependencies and use `dep:` syntax.
- One crate per replaceable capability. Crates are flat under `crates/`.
- All dependencies declared once in `[workspace.dependencies]`, used with
  `workspace = true`.
