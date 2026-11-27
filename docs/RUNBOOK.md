# Runbook

Operational guide for the typed observation/action agent described in
[ARCHITECTURE.md](../ARCHITECTURE.md). ADR-0033 and later ADRs describe the
current design; ADR-0024 and ADR-0025 are history. This runbook covers local
checks, SSH edits, and the live WhatsApp boundary. It does not add runtime
behavior.

## Hard boundaries

- Operate from the PC only. There is no systemd unit; start and stop the process
  by hand.
- One bound group: `120363414161396572@g.us`. Do not retarget it from chat.
- Never unlink the bridge, start a second bridge session, or send probe/reaction
  messages to test the pipeline.
- No shell commands from WhatsApp. No reaction or forward begging. Teaching gets
  one short footer; the exact capability answer stays as documented in
  SAFETY.md.
- `tutor_enabled = false` denies outbound side effects with no fallback path.
  Toggle it only by local/SSH config edit.

## Before you touch anything

Run from `/home/kristency/Projects/whatsapp-agent`:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-features --all-targets
cargo test --workspace --all-features
cargo check --workspace --all-targets --no-default-features
./scripts/check-independent.sh
cargo audit
cargo test -p wa-agent --test typed_parity -- --nocapture
```

If any gate fails, stop. The typed parity test is the regression gate for every
observable surface; a failure there means the run is not safe to start.

Environment:

```bash
export WA_CONFIG=config/config.toml
export OPENAI_API_KEY=...        # or GROQ_API_KEY / NVIDIA_API_KEY
export WA_ADMIN_TOKEN=...        # local control-plane bearer token
```

Config is schema v5 with unknown-key rejection. Provider keys stay in
environment variables named by `api_key_env`; never write them into TOML.

## Local operation (no WhatsApp traffic)

The default build has content adapters but no live transport:

```bash
cargo run -p wa-app --bin wa-app
```

Check the process without contacting WhatsApp:

```bash
curl -s http://127.0.0.1:8081/health
curl -s http://127.0.0.1:8081/ready
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  http://127.0.0.1:8081/settings
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  http://127.0.0.1:8081/topics
```

`/health` and `/ready` are public. Every other route requires the bearer token.
`/events` is an SSE stream of typed notifications; it is not the system of
record.

Content-only provider check (no bridge):

```bash
# Reads config/config.toml and credentials from .env; no bridge involved.
cargo run -p wa-app --example provider_smoke
```

Success prints `provider returned: ...`. A failure here is a provider/config
problem, not a WhatsApp problem.

## Local state inspection

The agent state DB is `var/agent.db` (SQLite). Inspect it read-only:

```bash
sqlite3 var/agent.db '.tables'
sqlite3 var/agent.db 'select count(*) from typed_observations;'
sqlite3 var/agent.db 'select trace_ref, sequence from typed_traces order by sequence desc limit 5;'
sqlite3 var/agent.db 'select * from typed_trace_attempts order by rowid desc limit 10;'
sqlite3 var/agent.db 'select approval_ref, status, payload from typed_approvals order by created_at desc limit 10;'
sqlite3 var/agent.db 'select * from audit order by rowid desc limit 20;'
```

`typed_observations` is immutable; `typed_traces` has one header per correlation
key and `typed_trace_attempts` records each decision without rewriting earlier
attempts. Per-turn decisions live there, not in `/audit`. `seen_messages` holds
dedupe keys, `topics` holds typed lesson plans, and `lesson_state` rows from
migration `0003` are unused history.

## Editing config and topics over SSH

Edits happen on the PC over SSH, never from WhatsApp:

1. Stop the running process by hand. No service manager is configured.
2. Edit `config/config.toml` or `config/topics.json` with a local editor.
3. Validate before restart:

   ```bash
   cargo check --workspace --all-features --all-targets
   jq empty config/topics.json
   ```

4. Restart with `WA_CONFIG` set as above and the same environment. Confirm via
   `/settings`, `/topics`, and the local DB. Do not confirm by sending a
   message.

Config rules: `schema_version = 5`, `allowed_chats` lists exact JIDs,
`control_senders` lists verified operator senders, and `[[routes]]` is an
ordered primary plus fallbacks. Chat text never selects a route or changes
these values. Topic timestamps in `scheduled_for` are RFC 3339; a numeric
`next_due` is accepted at load as the initial cursor. A dated one-shot topic
retires after opening; a recurring plan advances its saved cursor.

## Live WhatsApp boundary

The live transport is opt-in:

```bash
cargo run -p wa-app --bin wa-app --features live
```

The bridge uses `whatsapp.db_path` from config (`var/whatsapp.db` by default),
`bridge_id`, `device_name`, and optional `pair_phone`. Leave `pair_phone` unset
to link by QR on first start. `allowed_numbers` screens digits before domain
checks; `allowed_chats` still applies. Rate limits come from
`min_send_interval_ms` and `send_burst` in the `[whatsapp]` config block.

Only `wa-whatsapp/src/live.rs` and `observation.rs` name whatsrust types.
`ObservationMapper` binds opaque chat/message refs in the same process
generation as the agent; if the process restarts, refs must be re-bound from a
new observation. `DryRunTransport` uses the same typed ports and never opens a
second session.

After a real inbound event, verify locally:

```bash
sqlite3 var/agent.db 'select * from typed_observations order by sequence desc limit 1;'
sqlite3 var/agent.db 'select * from typed_trace_attempts order by rowid desc limit 5;'
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  'http://127.0.0.1:8081/audit?limit=20'
```

Do not send a probe message to check delivery. If an observation is missing,
check the bridge log and DB, not the chat.

## Approvals

Pending approvals carry a `BoundAction` plus `capability_version`. List them,

then decide with the fingerprint from that response:

```bash
curl -s -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  http://127.0.0.1:8081/approvals

curl -s -X POST -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"fingerprint":"<exact-fingerprint>"}' \
  http://127.0.0.1:8081/approvals/<approval-ref>/approve

curl -s -X POST -H "Authorization: Bearer $WA_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"fingerprint":"<exact-fingerprint>"}' \
  http://127.0.0.1:8081/approvals/<approval-ref>/deny
```

The domain recomputes the fingerprint; a tampered or unversioned row fails
closed, and a consumed approval cannot be reused. SSE emits
`approval.pending`, `approval.granted`, and `approval.denied` as notifications
only. Never exercise an approval in a test chat.

## Audit facts

`GET /audit` holds sparse durable lifecycle facts only:

- `topics.loaded`, `config.reload`
- `topic.saved`, `topic.destination_ignored`, `topic.invalid`, `topic.blocked`,
  `topic.skipped`, `topic.sent`, `topic.deferred`
- `lesson.opened`
- `moderation.requested`

Replies, silences, denials, and research decisions are in observations and trace
attempts. If `/audit` lacks a per-turn decision, that is expected.

## Common failures

| Symptom | Safe response |
| --- | --- |
| `/ready` fails | Check config path, env vars, and local state DB; do not touch the bridge |
| Provider smoke fails | Check `[[providers]]`, env var names, and endpoint reachability |
| Unknown config key | Remove the key; schema v5 rejects unknown fields at startup |
| No observation for a real message | Inspect whatsrust DB/log and `ObservationMapper`; never probe the chat |
| Approval mismatch | Re-list `/approvals`; use the exact fingerprint; never bypass the policy |
| Topic not sent | Check `scheduled_for`/`next_due`, `allowed_chats`, and `topic.*` audit facts |
| Ref resolution failure | Restart the process so refs bind to a fresh observation generation |

## Escalation

If the typed parity gate fails, an approval is rejected unexpectedly, or the
bridge needs unlinking, stop the process and escalate. Do not improvise a new
path around the authority, validation, or binder.
