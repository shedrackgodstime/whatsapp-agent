# Change playbook

The point of this project is that the left column stays local. If a change in the
left column forces edits in the "Does not touch" column, the boundary is wrong.
Fix the boundary first, then make the change.

| You want to… | Touch | Does not touch |
|---|---|---|
| Change model/provider | `config/config.toml` route + `wa-llm` | domain, agent, web, whatsapp |
| Add Anthropic/Gemini/Ollama/Groq | new module in `wa-llm`, one config route | everything else |
| Replace `rig-core` with `adk-rust` v3 | rewrite `wa-llm` against `TutorDriver`, rerun contract tests | domain, agent, web, state |
| Change WhatsApp transport library | rewrite `wa-whatsapp` only | reasoning, policy, web |
| Add a second chat channel | new adapter implementing `InboundStream` + `MessageSink` | agent, domain, scheduler |
| Swap cron → Restate | rewrite `wa-scheduler` or implement `ScheduleSink` in `wa-whatsapp` | agent, domain |
| Delete the web UI | delete `wa-web` member + remove from `wa-app` | domain still testable |
| Move config from files → web DB | new `ConfigProvider` impl in `wa-state`, keep figment for SSH | no other crate reads raw config |
| Add a new skill format | new `SkillSource` impl in `wa-config` | agent logic |
| Change DB schema | new numbered migration in `wa-state`, update `From<Row>` | domain types |
| Change spam/injection rule | `wa-domain/src/policy.rs` + its unit tests | adapters, LLM, transport |
| Add a new driver tool | typed tool in `wa-llm` + a bound `TurnOutcome` field/action in domain, register once | transport internals, approval ids |
| Remove MCP entirely | delete `wa-mcp` member + wiring | nothing depends on it |
| Change approval rule | `wa-domain::policy::{moderation_requires_approval, reply_requires_approval}` + tests | adapters |
| Change how replies look | `wa-domain/src/presentation.rs`, the two prompts in `wa-llm`, ADR-0031 | transport internals, targets, approvals |
| Change admin listen address | `config/config.toml` only | code |

## How to extend safely

1. **Add a capability, not a special case.** If a new provider/channel/storage is
   needed, implement the port. Do not add `if provider == "…"` to the agent.
2. **One port per capability.** If an adapter cannot implement a whole trait, split
   the trait (interface segregation) rather than adding `unimplemented!()`.
3. **New config keys require a schema bump** in `Settings::schema_version` and a
   migration note. `deny_unknown_fields` makes stale editors fail loudly.
4. **New driver intent requires a `#[non_exhaustive]` field or `RequestedAction`
   variant** and an arm in the agent's match. The compiler will find every missed
   arm. New wire fields must not carry chat, message, approval, or permission data.
5. **Every new adapter gets a conformance test** in `wa-contracts` style.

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
