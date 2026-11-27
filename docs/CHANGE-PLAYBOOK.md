# Change playbook

Use this when changing the typed observation/action agent. ADR-0033 and later
ADRs describe the current design; ADR-0024 and ADR-0025 are history. Keep ADRs
and the CHANGELOG
untouched — this file, [ARCHITECTURE.md](../ARCHITECTURE.md),
[README.md](../README.md), [RUNBOOK.md](RUNBOOK.md), and
[SAFETY.md](SAFETY.md) are where current behavior is described.

## Where a change belongs

| Change | Files to touch | Gate |
| --- | --- | --- |
| New inbound surface | `wa-whatsapp/src/observation.rs` mapper, a `TutorObservation` variant with trust labels/opaque refs, `wa-domain/src/observation/authority.rs`, and `crates/wa-agent/tests/typed_parity.rs` | Parity test plus `cargo test --workspace --all-features` |
| New exact operator command | `wa-domain/src/observation/control.rs` (`ExactCommand` + parser), authority arm, `policy::sender_matches_control`, and SAFETY.md command table | Parser unit tests; unauthorized form must stay ordinary chat |
| New outbound effect | A `TutorAction` variant, `validate`/`bind` arms, a `BoundAction` variant, `ActionSink` implementation, presentation coverage, and `ApprovalPolicy` entry if it has side effects | Conformance test through `validate → bind → presented()` |
| New content/provider behavior | `wa-llm` (`ContentComposer`/`ResearchRunner`/`LessonComposer`) and `[[routes]]`/`[[providers]]` in typed config | `provider_smoke`; no live WhatsApp probing |
| New topic behavior | `wa-scheduler/src/topics.rs`, `TopicSource`, `LessonWriter`, and `config/topics.json` examples | `validate_topics` plus a scheduler test |
| Config change | `wa-domain/src/config.rs`, `wa-config` parsing, and owned docs; bump `schema_version` only for incompatible changes | Startup rejects unknown keys |
| State/approval change | The exact port in `wa-domain/src/ports.rs`, `wa-state` SQLite + memory implementations, a backward-readable migration, and the observation store if trace data changes | `cargo check --workspace --all-targets --no-default-features` |
| Control-plane change | `wa-web/src/router.rs` against `ApprovalPort` or `EventPublisher` only | Token-gated route test; no direct agent dependency |

## Rules

1. **One authority.** `wa_domain::observation::authority::decide` is the only
   place that selects a `TutorAction`. Do not add a second controller, a
   model-supplied action, or a bypass path.
2. **Trust labels and opaque refs on every observation field.** If a value
   cannot be shown safely to the model, keep it in `RawContext` or
   transport-only state and say why in the type docs.
3. **Validate, approve, bind, present once.** No adapter may construct a
   `BoundAction` directly or skip `ApprovalPolicy`. Presentation belongs only in
   `wa-domain/src/presentation.rs`.
4. **Replace stale documentation in the same PR.** Do not append caveats over
   old descriptions. ADRs and the CHANGELOG stay as history; only the five
   owned current-facing docs describe today's behavior.
5. **Every port implementation gets a conformance test** in the
   `crates/wa-agent/tests/typed_parity.rs` style, including denial and
   fail-closed approval cases.
6. **Features stay additive.** `rig` remains default content; `live` only adds
   the whatsrust transport. Never add a second session, probe message, or
   shell-from-WhatsApp path.

## How to remove safely

1. Delete the crate directory and its `[workspace.dependencies]` entry.
2. Remove only the wiring in `wa-app`.
3. Keep a port in `wa-domain` while any use case still references it; delete the
   port when nothing does.
4. Run `cargo check --workspace --all-targets --no-default-features` to expose
   dead feature links.

## How to update safely

- Patch: behavior fix inside an adapter, no port or config change.
- Minor: new optional port method with a default, new `#[non_exhaustive]`
  variant, new feature, or new backward-readable migration.
- Major: port signature change, removed variant, config schema bump, or crate
  removal.
- Dependency majors get their own PR with `cargo tree -d` review and a CHANGELOG
  note.
