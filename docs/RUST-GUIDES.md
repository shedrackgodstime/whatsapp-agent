# Rust guides we hold ourselves to

| Source | What we take from it |
|---|---|
| [Rust API Guidelines — checklist](https://rust-lang.github.io/api-guidelines/checklist.html) | common traits, conversions via `From`/`TryFrom`, object safety, predictable names |
| [Rust API Guidelines — flexibility](https://rust-lang.github.io/api-guidelines/flexibility.html) | minimize assumptions with generics; don't expose nested generic types |
| [Rust API Guidelines — future-proofing](https://rust-lang.github.io/api-guidelines/future-proofing.html) | sealed traits, `#[non_exhaustive]`, additive evolution |
| [Microsoft Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/guidelines/project/) | M-CARGO-WORKSPACE, M-CRATES-FLAT-FOLDER, M-MSRV, M-DI-HIERARCHY, M-SIMPLE-ABSTRACTIONS |
| [Pragmatic Rust Guidelines — UX](https://microsoft.github.io/rust-guidelines/guidelines/libs/ux/index.html) | prefer concrete → generic → `dyn Trait`; narrow traits; avoid wrapper types |
| [Rust SME Cookbook — architecture checklist](https://rust.codeguides.io/architecture-design/architecture-decision-checklist/) | domain purity, thin handlers, typed config, graceful shutdown, ADRs |
| [Rust SME Cookbook — cargo best practices](https://rust.codeguides.io/cargo/best-practices/) | lockfile policy, feature hygiene, `cargo audit`, dedupe with `cargo tree -d` |
| [Apollo rust-best-practices](https://github.com/apollographql/rust-best-practices) | prefer `Result`, no panic in libraries, `thiserror` per crate, `anyhow` only in binaries |
| [Microsoft RustTraining — crate architecture](https://github.com/microsoft/RustTraining/blob/main/rust-patterns-book/src/ch15-crate-architecture-and-api-design.md) | feature flags with `dep:`, workspace manifests, `compile_error!` guards |
| [Microsoft RustTraining — engineering tricks](https://microsoft.github.io/RustTraining/engineering-book/ch12-tricks-from-the-trenches.html) | `cargo-hack` feature matrix, `--locked` CI check, dep deduplication workflow |
| [Bulletproof Rust Web — architecture](https://gruberb.github.io/bulletproof-rust-web/architecture.html) | layered/hexagonal Rust, dependency rule, thin axum handlers, trait-based ports |
| [The Cargo Book](https://doc.rust-lang.org/cargo/) | workspace inheritance, features, profiles, lockfile semantics |
| *Rust for Rustaceans* (Jon Gjengset) | trait design, lifetimes, architecture for long-lived libraries |
| *Zero To Production In Rust* (Luca Palmieri) | typed config, telemetry, graceful shutdown, deployment discipline |

## Rules derived from these guides

1. No `unsafe` (`[workspace.lints.rust] unsafe_code = "forbid"`).
2. No `unwrap`/`expect` in library code; tests are exempt.
3. `thiserror` in every library; `anyhow` only in `wa-app`.
4. Newtypes for IDs; `TryFrom` instead of unchecked constructors.
5. `#[non_exhaustive]` on public enums/structs that will grow.
6. Traits narrow and object-safe via `async_trait`; no framework types in signatures.
7. Features named after capabilities, optional deps via `dep:`, minimal `default`.
8. MSRV declared (`rust-version = "1.97"`), toolchain pinned, lockfile committed.
9. CI: fmt, clippy `-D warnings`, tests all features, check no-default-features,
   domain dependency check, `cargo audit`.
