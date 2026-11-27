# whatsapp-agent

A standalone, Rust-only agentic control service for WhatsApp group tutoring.
It is **not** a WhatsApp protocol implementation: the transport is an adapter
behind a port. One process owns config → driver → providers → permission-gated
tools → event stream → persistent state. It runs on this PC only; the live
transport is opt-in and bounded to the configured allowlist.

The goal of this repository is **cheap, safe change**. Which adapter we start with
is unimportant; what matters is that replacing, extending, removing, or updating any
one part is a local edit with a known blast radius.

## Start here

- [ARCHITECTURE.md](ARCHITECTURE.md) — dependency rule, driver host, session events, ports.
- [docs/CHANGE-PLAYBOOK.md](docs/CHANGE-PLAYBOOK.md) — "I want to change X" → exact files touched.
- [docs/SAFETY.md](docs/SAFETY.md) — untrusted-input, question, and approval rules.
- [docs/RUST-GUIDES.md](docs/RUST-GUIDES.md) — the engineering standards we hold ourselves to.
- [docs/adr/](docs/adr/) — one Architecture Decision Record per boundary decision.
- ADR-0025 is the current tutoring design. ADR-0024 is retained as a superseded
  historical record; its phase/classifier approach was rejected.

## Quickstart

```bash
cargo check --workspace
cargo test --workspace
cp .env.example .env               # local secrets; .env is gitignored
cargo run -p wa-app                 # model-backed tutor driver when keys are present; dry-run WhatsApp sink
cargo run -p wa-app --no-default-features  # fully offline: rule driver, no provider calls
cargo run -p wa-app --features live        # real WhatsApp via whatsrust (linked session required)
```

The default binary includes the rig provider adapter. It calls a model only when
the keys named in `config/config.toml` are available from the environment or the
local `.env`; otherwise it logs the missing credential and uses the offline rule
driver. The default WhatsApp transport is a dry-run sink — no session, no sends
to the network. The live adapter is opt-in with `--features live` and reads
`[whatsapp]` settings (session DB, allowed numbers, pacing); it must be validated
against a linked session before it is enabled. See ADR-0008. Operator instructions
in `config/AGENTS.md` and `config/skills/*/SKILL.md` are trusted context loaded
every turn. They are not executable, are kept separate from group messages, and
can be edited over SSH without a restart (ADR-0018).

## How the tutor behaves

There is no phase machine and no student-turn classifier. `TutorDriver` reads a
durable session event stream and decides what a human tutor would do: explain,
affirm, correct, clarify, summarize, ask one useful question, or stay quiet. A
reply does not owe a question. Silence is a valid turn.

A tracked question exists only when the model calls the `ask_question` tool. The
driver stores at most one open question per group and rejects a near-duplicate.
A question mark in ordinary reply text is just conversation — it is stored as a
tutor message but never becomes a quiz question (ADR-0026). `wa-agent` binds
every reply to the exact verified inbound message; the model cannot choose a
chat, message id, approval, or tool permission (ADR-0025).

The driver receives a trusted capability projection of its WhatsApp environment
instead of raw bridge schemas. It sees the current message handle, bounded
read-only recent refs, whether the student quoted a message, and the tools it may
use. It can choose a WhatsApp quote reply or a single allowlisted emoji reaction,
but targets are opaque handles resolved by the use case. Raw `whatsrust`
capabilities stay behind the transport; only the safe projection reaches the
model (ADR-0027).

An operator listed in `config.control_senders` can ask `/audit` (or `/audit N`,
`1..=12`) in the group for a deterministic, quote-bound status and capability
report. The exact `/tools` or `/capabilities` command returns the trusted tool
catalog the same way. These commands are handled before the driver, never
interpreted by the model, and sanitized so no raw ids or audit detail appear in
the group. Other senders and malformed forms are treated as ordinary chat
(ADR-0028, ADR-0029).

In normal chat the operator can also ask what the agent can do or ask it to use
its safe tools. The model answers from that same trusted catalog and, for a
clear operator request, actually calls the matching research, quote/reply,
reaction, question, completion, or moderation tool. Exact sender-bound commands
(`/reply`, `/search`, `/fetch`, `/react`, `/ask`, `/complete`, `/moderate`) run
those tools before the model with content-only payloads and targets bound to the
current message. Destructive variants stop at a fingerprint-bound approval. A
shell tool is deliberately absent. Non-operators get generic capability talk and
cannot make the model list internal tools or claim permissions it does not have
(ADR-0029, ADR-0030).

Replies use WhatsApp-native formatting, not pasted Markdown: single `*bold*`,
`_italic_`, `~strike~`, triple-backtick blocks, inline backticks, and
line-leading list or quote markers. The model is prompted for that syntax and
uses it sparingly: short keywords, real steps or options, ordered numbers,
quoted words, and exact values only. A pure outbound presentation layer
normalizes common Markdown before any send.
Code blocks stay literal, every message still reads as plain text on older
clients, and formatting never influences targets or permissions (ADR-0031).

Lessons are driven by `config/topics.json`. Each row carries a destination chat,
an RFC 3339 `scheduled_for`, and a trusted brief; the scheduler opens due rows
and the model writes the tutorial from the brief and local skills. Dated rows are
one-shot by default; recurring rows keep a cadence and saved cursor. The
scheduler owns when and where; `LessonWriter` owns what is said (ADR-0021). An
opening ends naturally and never stores a question from its prose.

## Provider setup

`config/config.toml` uses schema v3. Each `[[providers]]` entry names the env var
that holds its API key; secrets are never stored in the file. Resolution goes
through the domain `SecretReader` port: `<NAME>_FILE` wins over `<NAME>`, and an
unreadable `_FILE` fails closed. The `[whatsapp]` section holds the live bridge's
session DB and pacing settings. Model strings are
`<provider_id>:<provider model name>`, so changing provider is a config edit.
Only the first colon separates the provider; model names may contain slashes.
To check the wired provider without touching WhatsApp, run
`cargo run -p wa-app --example provider_smoke` from the repository root; it makes
one bounded driver turn and prints the `TurnOutcome`, never the key. Config and
local `.env` edits reload live; process variables require a restart.

```toml
[[providers]]
id = "nvidia"
kind = "OpenAiCompatible"
api_key_env = "NVIDIA_API_KEY"
base_url = "https://integrate.api.nvidia.com/v1"

[[routes]]
task = "Reply"
model = "nvidia:nvidia/nemotron-3.5-bolt-e4b"
fallback = ["groq:openai/gpt-oss-120b"]
```

## Crate map

| Crate | Role | Depends on |
|---|---|---|
| `wa-domain` | Pure types, rules, ports. No framework, no DB, no IO library. | serde, thiserror, async-trait |
| `wa-agent` | Driver host: screen → drive → act → audit. | `wa-domain` only |
| `wa-config` | `figment` + `notify` adapter for `ConfigProvider`; `SecretReader` from env; trusted local instruction and lesson-plan files. | `wa-domain` |
| `wa-state` | SQLite adapter for `StateRepository` + in-memory fake, including session events. | `wa-domain` |
| `wa-llm` | `TutorDriver` adapters: rig provider router, typed tools, bounded step loop, offline echo/rule fallbacks. | `wa-domain` |
| `wa-whatsapp` | Transport ports. Dry-run default; opt-in `whatsrust` live bridge. | `wa-domain` |
| `wa-scheduler` | `ScheduleSink` interval driver and topic-driven lesson dispatch. | `wa-domain` |
| `wa-web` | Axum control plane: public probes, token-gated settings/topics/audit/SSE/approvals. | `wa-domain` |
| `wa-mcp` | Future native MCP surface. Descriptor only today. | none |
| `wa-app` | Composition root: the single binary, wiring, shutdown, hot driver swap. | all adapters |
| `wa-contracts` | Shared conformance suite every adapter must pass. | `wa-domain`, tokio |

## The one rule

Dependencies point inward. `wa-domain` imports no adapter crate, and adapters never
leak their framework types into a port. If a change forces you to edit a crate in the
"Does not touch" column of the change playbook, the boundary is wrong — fix it first.
