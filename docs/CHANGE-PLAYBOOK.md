# Change playbook

The point of this project is that the left column stays local. If a change in the
left column forces edits in the "Does not touch" column, the boundary is wrong.
Fix the boundary first, then make the change.

Agent-layer changes must also satisfy the written redesign contract in
[`docs/redesign/`](redesign/README.md) and
[ADR-0033](adr/0033-observation-action-architecture.md). Do not add a prose patch
where a typed field is missing.

| You want to… | Touch | Does not touch |
|---|---|---|
| Change model/provider | `config/config.toml` route + `wa-llm` | domain, agent, web, whatsapp |
| Add Anthropic/Gemini/Ollama/Groq | new module in `wa-llm`, one config route | everything else |
| Replace `rig-core` with another SDK (for example `adk-rust`, only by new ADR) | rewrite `wa-llm` behind `TutorDriver`, rerun contract tests | domain action/trust schemas, agent binding, web, state |
| Change WhatsApp transport library | rewrite `wa-whatsapp` only | reasoning, policy, web |
| Add a second chat channel | new adapter implementing `InboundStream` + `MessageSink` | agent, domain, scheduler |
| Swap cron → Restate (only by new ADR) | rewrite `wa-scheduler` or implement `ScheduleSink` in `wa-whatsapp` | agent decision/binding, domain schemas |
| Delete the web UI | delete `wa-web` member + remove from `wa-app` | domain still testable |
| Move config from files → web DB | new `ConfigProvider` impl in `wa-state`, keep figment for SSH | no other crate reads raw config |
| Add a new skill format | new `SkillSource` impl in `wa-config` | agent logic |
| Change DB schema | new numbered migration in `wa-state`, update `From<Row>` | domain types |
| Change spam/injection rule | `wa-domain/src/policy.rs` + its unit tests | adapters, LLM, transport |
| Add a new driver tool | `TutorAction` arm + validator + binder + trace in domain/agent, register once; legacy `TurnOutcome` is frozen except for the compatibility adapter | transport internals, approval ids |
| Remove MCP entirely | delete `wa-mcp` member + wiring | nothing depends on it |
| Change approval rule | `wa-domain::policy::{moderation_requires_approval, reply_requires_approval}` + tests | adapters |
| Change how replies look | `wa-domain/src/presentation.rs` + presentation hints in `wa-llm`, ADR-0031; prompts are non-authoritative hints | typed action semantics, targets, approvals |
| Change admin listen address | `config/config.toml` only | code |
| Change what the agent can perceive | typed `TutorObservation` mapper + domain type + conformance test | prompt heuristics, runner target logic |
| Change a teaching decision | `TutorAction` variant/schema + validator + binder + trace | chats, raw ids, approvals, transport internals |
| Change durable memory | typed `SessionEvent`/`WorkingSet` + replay test | audit-string parsing, `[R1]` digest reparsing |
| Remove a heuristic | typed replacement + replay evidence + contract note | safety guarantees, live behavior without a gate |

## How to extend safely

1. **Add a capability, not a special case.** If a new provider/channel/storage is
   needed, implement the port. Do not add `if provider == "…"` to the agent.
2. **One port per capability.** If an adapter cannot implement a whole trait, split
   the trait (interface segregation) rather than adding `unimplemented!()`.
3. **New config keys require a schema bump** in `Settings::schema_version` and a
   migration note. `deny_unknown_fields` makes stale editors fail loudly.
4. **The legacy `TurnOutcome` wire is frozen** except for the compatibility
   adapter. New behavior requires a `TutorAction` arm, a validator check, a binder
   arm, a trace field, replay fixtures, and a new ADR if the boundary changes; see
   `docs/redesign/08-type-and-policy-schemas.md`. New wire fields must not carry
   chat, message, approval, or permission data.
5. **Every new adapter gets a conformance test** in `wa-contracts` style.
6. **Every new observation field needs a trust label and an opaque ref.** If it
   cannot be shown safely to the model, keep it transport-only and say why.

## How to remove safely

1. Delete the crate directory and its `[workspace.dependencies]` entry.
2. Remove the wiring in `wa-app` only.
3. Keep the port in `wa-domain` if anything else can implement it; delete the port
   only when no use case references it.
4. Run `cargo check --workspace --no-default-features` — dead feature links show up.

## How to update safely

- Patch: behavior fix inside an adapter, no port or config change.
- Minor: new optional port method with default, new `#[non_exhaustive]` variant,
  new feature, new migration that is backward readable.
- Major: port signature change, removed variant, config schema bump, crate removal.
- Dependency majors get their own PR with `cargo tree -d` review and a CHANGELOG note.
