# WhatsApp Agent

A typed observation → authority → action agent for one bound study group.
`wa-whatsapp` maps real whatsrust events into immutable domain observations;
`wa-agent` asks one domain authority for a single `TutorAction`; validation and
binding turn that action into an outbound effect presented once at the
WhatsApp-native boundary.

The model only proposes content or grounded study answers. It never chooses a
chat, a recipient, a permission, or an approval. There is no second
model-driven control loop and no fallback path around the domain authority
(ADR-0033 and later ADRs describe this typed design; ADR-0024 and ADR-0025 are
history where they conflict).

## What is enabled today

- Typed perception with opaque chat/message refs bound in the same process
  generation; only `wa-whatsapp` names whatsrust types.
- One authority (`wa_domain::observation::authority::decide`) returning a
  `TutorAction`, followed by `validate` and `bind(...).presented()` as the only
  outbound path.
- Exact operator commands (`/audit`, `/tools` or `/capabilities`, `/complete`
  or `/done`, `/reply` or `/say`, `/search` or `/web`, `/fetch` or `/read`,
  `/ask` or `/question`, `/react 👍` or `/reaction 👍`, and `/moderate` with
  `warn`, `revoke`, or `remove`). Group text is always study data, never a
  partial command.
- Approval-gated replies and destructive moderation using one `ApprovalPolicy`
  and bound-action fingerprints.
- Topic-driven lessons from `config/topics.json` using RFC 3339 `scheduled_for`
  timestamps; the file loader also accepts an epoch `next_due` cursor. Dated
  one-shot topics retire after their opening; recurring plans advance a cursor.
- SQLite or in-memory state with immutable observations and typed topics.
- Content-only model adapters (default `rig`; `live` enables the WhatsApp
  transport), a token-gated web control plane, and SSE approval events.

Out of scope: PC-only operation, one bound group
(`120363414161396572@g.us`), no unlink, no systemd, no shell-from-WhatsApp, no
reaction/forward begging, and one short footer after teaching. See
[docs/SAFETY.md](docs/SAFETY.md) for the full boundary.

## Quickstart

```bash
# 1. Local verification (no bridge, no network writes)
cargo fmt --all -- --check
cargo check --workspace --all-features --all-targets
cargo test --workspace --all-features
cargo check --workspace --all-targets --no-default-features
./scripts/check-independent.sh
cargo audit
cargo test -p wa-agent --test typed_parity -- --nocapture

# 2. Provide credentials and config
export OPENAI_API_KEY=...        # or GROQ_API_KEY / NVIDIA_API_KEY
export WA_ADMIN_TOKEN=...        # protects the local control plane
# config/config.toml is schema v5; edit locally or over SSH, never from chat.

# 3. Start the binary (add --features live only for the real bridge)
WA_CONFIG=config/config.toml cargo run -p wa-app --bin wa-app

# 4. Local probes and control (from the PC, with the admin token)
curl -s http://127.0.0.1:8081/health
curl -s http://127.0.0.1:8081/ready
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" http://127.0.0.1:8081/topics
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" http://127.0.0.1:8081/audit
```

Do not send probe messages or exercise approvals in a test chat. Use the local
probes and DB/state files for verification.

## Model provider checks

The default build uses the `rig` adapter. Check the configured completion
endpoint without any WhatsApp traffic:

```bash
# Reads config/config.toml and credentials from .env; no WhatsApp transport.
cargo run -p wa-app --example provider_smoke
```

The example prints `provider returned: ...` on success. The `live` feature adds
only the whatsrust transport; it does not add a second session or a second
agent.

## Configuration

Minimal shape of `config/config.toml` (unknown keys are rejected):

```toml
schema_version = 5
default_model = "nvidia:nvidia/nemotron-3.5-bolt-e4b"
allowed_chats = ["120363414161396572@g.us"]
control_senders = ["2348106356842"]
tutor_enabled = true

[[providers]]
id = "nvidia"
kind = "OpenAiCompatible"
api_key_env = "NVIDIA_API_KEY"
base_url = "https://integrate.api.nvidia.com/v1"

# Ordered candidates; fallbacks are tried in order, never selected by chat text.
[[routes]]
model = "nvidia:nvidia/nemotron-3.5-bolt-e4b"
fallback = ["groq:openai/gpt-oss-120b"]

[limits]
max_messages_per_minute = 20
require_approval = ["revoke_message", "remove_participants", "change_membership"]

[admin]
bind = "127.0.0.1:8081"
token_env = "WA_ADMIN_TOKEN"
```

`tutor_enabled` is the only trusted kill switch; `false` denies outbound side
effects and has no fallback path. Provider keys stay in environment variables
named by `api_key_env`. Chat cannot change config.

## Topics and lessons

`config/topics.json` is the typed lesson source. A topic carries a destination
JID, a subject, a body, and a timestamp. Values in `scheduled_for` are RFC 3339;
an epoch `next_due` number is accepted at load time as the initial cursor. A
dated topic with `one_shot = true` retires after its opening; recurring plans
keep a saved next cursor. The scheduler dispatches due topics through the same
validator/binder path as replies. The control plane exposes `GET /topics` and
`POST /topics` (one typed topic per post); edits to the JSON file are picked up
on the next load.

## Events, approvals, audit

- `GET /events` — typed agent events, including `approval.pending` and
  `observation.appended`.
- `GET /approvals` — pending approvals with their bound-action fingerprints.
- `POST /approvals/{id}/approve` and `/deny` with a JSON body
  `{"fingerprint": "..."}` — consume a pending approval; a mismatched
  fingerprint fails closed.
- `GET /audit` — sparse durable facts such as `topic.sent`, `lesson.opened`, and
  `moderation.requested`. Per-turn decisions live in immutable observations and
  trace attempts, not in this endpoint.

`GET /settings` reads the effective config. Config changes are made by editing
`config/config.toml` locally or over SSH and restarting the process; chat cannot
change it.

## Crate map

| Crate | Role |
| --- | --- |
| `wa-domain` | Observation types, authority, validation, binding, ports, policy, presentation |
| `wa-agent` | Single `Agent` use-case runner and typed parity gate |
| `wa-config` | Typed config and topic-file loading |
| `wa-whatsapp` | Typed perception, opaque refs, live and dry-run transports |
| `wa-llm` | Content-only model adapters (`ContentComposer`, `ResearchRunner`, `LessonComposer`) |
| `wa-scheduler` | Topic scheduling and validation |
| `wa-state` | `TypedStateRepository`, `ObservationStore`, approvals, SQLite/memory |
| `wa-web` | Public probes and token-gated control plane |
| `wa-mcp` | Descriptor only; no runtime control |
| `wa-app` | Composition root and feature wiring |

## Further reading

- [ARCHITECTURE.md](ARCHITECTURE.md) — ports, flows, and boundaries
- [docs/CHANGE-PLAYBOOK.md](docs/CHANGE-PLAYBOOK.md) — what to change where
- [docs/RUNBOOK.md](docs/RUNBOOK.md) — local, SSH, and live-boundary operations
- [docs/SAFETY.md](docs/SAFETY.md) — trust labels and hard boundaries
