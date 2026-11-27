# 0007 — Model/provider adapter

- Status: Accepted (amended 2026-11-26: real rig adapter implemented)
- Date: 2026-11-26

## Context

We need many providers (Groq, OpenAI-compatible, Anthropic, Gemini, Ollama), model
routing by task, future racing/failover, and eventually governed tool calls. No
provider SDK may leak into the agent.

## Decision

- `Reasoner` port: `DecisionContext → Decision`, both domain types.
- `wa-llm` is the only crate that may depend on an LLM SDK.
- `EchoReasoner` and `RuleReasoner` remain for offline tests and as an explicit
  fallback when provider credentials are absent.
- The production adapter is `RigReasoner` on `rig-core` **=0.47.1**, pinned exactly
  because that release line has a redesigned API. It uses `DynModel<Completion>`
  only; rig's newer agent runtime is not used because the domain already owns the
  decision loop.
- `rig-core` stays behind the `wa-llm/rig` feature, enabled by default in
  `wa-app`. `--no-default-features` builds a fully offline service.
- Provider selection is config-driven: model strings are
  `<provider_id>:<provider model name>` (e.g. `groq:openai/gpt-oss-120b`). Bare
  names use the `openai` provider when present, otherwise the first provider.
- Routes whose provider credential is absent are skipped; if no route has a
  credential, `wa-app` falls back to the offline rule reasoner.
- Provider credentials are resolved through the domain `SecretReader` port, not
  by direct environment reads in `wa-llm`. `wa-config::EnvSecrets` is the only
  environment adapter, so `<NAME>_FILE` secrets and fail-closed unreadable files
  behave identically for model providers and the admin token (ADR-0005).
- NVIDIA Nemotron 3.5 Bolt E4B is wired as an OpenAI-compatible provider at
  `https://integrate.api.nvidia.com/v1`. The published gateway's model list
  returns `nvidia/nemotron-3.5-bolt-e4b`, written in config as
  `nvidia:nvidia/nemotron-3.5-bolt-e4b`; only the first colon separates the
  provider id, so the slashes remain part of the model name. The Build playground
  adds a staging prefix to its own requests, but direct calls to
  `integrate.api.nvidia.com` must use the unprefixed id (a staged name returns
  404). It drives the Reply and Tutor routes with Groq/OpenAI fallbacks;
  Classify stays on the small Groq model with Nemotron as a fallback.
- Every OpenAI-compatible provider is pinned to rig's `Route::Chat`. rig 0.47
  defaults its OpenAI dialect to `/responses`, which gateways such as NVIDIA do
  not serve; the intent-only wire is defined against chat completions.
- Provider failures and malformed replies try the route's fallbacks, then fail
  closed with `PortError::Unavailable`. No send is produced on a parse failure.
  The error lists every attempt so a missing fallback credential cannot hide the
  primary provider's actual failure.
- Routes are rebuilt and swapped on config reload (ADR-0005), so changing a
  provider or its credential does not need a process restart.
- `cargo run -p wa-app --example provider_smoke` performs one bounded,
  intent-only call through the real config → `SecretReader` → rig path. It is a
  developer check only: no WhatsApp transport is involved and no message is sent.

## Consequences

- Provider changes are one crate + config. `wa-domain`, `wa-agent`, `wa-web`, and
  `wa-whatsapp` do not change when a provider SDK or endpoint changes.
- The model never names a recipient or tool (ADR-0015). Adding model-callable
  tools is a separate, approval-gated decision.
- `Decision` must stay model-agnostic; adding a variant is a major change and
  requires updating the structured wire schema and contract tests.
- Adding Anthropic/Gemini/Ollama means another module in `wa-llm` plus a provider
  route, not a change to the agent.
