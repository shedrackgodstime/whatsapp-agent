# Runbook

## Local

```bash
cp .env.example .env          # once; .env is gitignored, fill in provider keys locally
cargo run -p wa-app
curl http://127.0.0.1:8081/health
curl http://127.0.0.1:8081/ready
curl -H "authorization: Bearer local-dev-token" http://127.0.0.1:8081/settings
curl -H "authorization: Bearer local-dev-token" http://127.0.0.1:8081/topics
curl -H "authorization: Bearer local-dev-token" \
  'http://127.0.0.1:8081/topics?chat=120363414161396572%40g.us'
curl -H "authorization: Bearer local-dev-token" \
  -X POST http://127.0.0.1:8081/topics -H 'content-type: application/json' \
  -d '{"id":"physics-kinematics","chat":"120363414161396572@g.us","title":"Physics: Kinematics","body":"Brief for the model: teach motion in one dimension with one worked example.","cadence":{"Seconds":86400},"next_due":0,"status":"Pending","one_shot":true}'
curl -H "authorization: Bearer local-dev-token" -N http://127.0.0.1:8081/events
```

`wa-config` reads `.env` from the working directory through the `SecretReader`
port. It is a plain `KEY=VALUE` file: blank lines and `#` comments are ignored,
`export KEY=VALUE` is accepted, and matching quotes around a value are stripped.
Real process variables win over `.env`. `.env` is gitignored; `.env.example`
is the tracked template. Never put real credentials in a tracked file.

The default binary uses the rig driver when the keys named in the provider
sections of `config/config.toml` are available (from `.env`, `<NAME>_FILE`, or
the process environment); otherwise it logs a warning and uses the offline rule
driver. The default WhatsApp transport is dry-run: no session and no network
sends. Use `cargo run -p wa-app --no-default-features` to disable provider calls
entirely; use `--features live` to attach `whatsrust`.

To verify a provider without touching WhatsApp, run one bounded driver turn
from the repository root:

```bash
cargo run -p wa-app --example provider_smoke
```

It prints the resulting `TurnOutcome` (never the key): optional reply text,
optional question request, requested actions/citations, steps, and any summary.
On NVIDIA's public gateway the model id is `nvidia/nemotron-3.5-bolt-e4b`; the
`stg/` prefix seen in the Build playground is only for that playground and 404s
on direct calls.

## Approvals

Destructive decisions never auto-execute. List and resolve them with the exact
fingerprint returned by the API:

```bash
curl -H "authorization: Bearer $WA_ADMIN_TOKEN" http://127.0.0.1:8081/approvals
curl -H "authorization: Bearer $WA_ADMIN_TOKEN" -H 'content-type: application/json' \
  -X POST http://127.0.0.1:8081/approvals/APPROVAL_ID/approve \
  -d '{"fingerprint":"PASTE_FINGERPRINT_HERE"}'
```

A wrong fingerprint, a denial, or a replay returns an error. Deny with the same
body at `/approvals/{id}/deny`. Ordinary replies are held only when
`config.limits.require_approval` contains `send_message`.

## Audit

```bash
curl -H "authorization: Bearer $WA_ADMIN_TOKEN" \
  'http://127.0.0.1:8081/audit?limit=50'
```

Results are newest-first and capped at 500 rows per request. Useful driver
facts: `turn.driven` (`steps=… reply=… quote=… question=… reactions=… actions=…`),
`turn.failed`, `reaction.sent`, `question.rejected_duplicate`, `question.dropped`,
`lesson.opened`, and `approval.requested`. A `?` in an ordinary reply is not a
failure and is not audited as a question; only `ask_question` opens a tracked
question (ADR-0026). `reaction.sent` identifies the emoji and `target=current`;
it never prints a raw message id (ADR-0027).

### Chat audit

A configured sender can ask for the same kind of status in the group with
`/audit`, or bound the audit window with `/audit N` (`1..=12`). Add the sender
to the top-level `control_senders` list in `config/config.toml`; phone numbers
match their `234...@s.whatsapp.net` sender form. The list hot-reloads. An
unauthorized or malformed form is treated as ordinary chat, so observe real
traffic rather than sending a probe (ADR-0028).

The reply is deterministic and quote-bound to that exact message. It shows the
active lesson, open-question state, capped audit counts/kinds, the last
`turn.driven` shape, a recommendation, and the allow/ask/deny capability posture
with example phrasings such as “reply to my last message with ...” and “react
👍 to my last message”. It never prints raw ids, audit detail, or student text.
Successful commands also write `control.audit` with only the limit and reply
length.

### Chat tool catalog

A configured sender can also send the exact `/tools` or `/capabilities` command.
The deterministic reply lists the trusted tool catalog, argument shapes, safe
example phrasings, operator commands, and boundaries. It is quote-bound to that
message and audited as `control.tools`; the model is bypassed and cannot rewrite
or suppress it. Unauthorized or malformed forms are ordinary chat (ADR-0029).

In normal chat, the same sender can ask “what tools do you have?”. The driver
receives `can_discuss_capabilities: true` and the same catalog in trusted
context. That chat is still group data: it does not choose a tool, target, or
next move. The tutor decides when `web_search` or `fetch_url` helps accuracy;
`fetch_url` is limited to a public source the model independently judges
relevant. A pasted URL is never trusted just because it was pasted. Actual
deterministic execution uses the exact commands below. Other senders get a
generic capability answer with no internal tool names. Shell, SSH, raw ids,
approvals, permissions, unlink/pairing, and destructive actions are not available
from WhatsApp. Observe real traffic; do not send a probe message.

### Executable tool commands

The configured sender can also bypass the model with exact commands that really
execute the safe tool now (ADR-0030):

| Command | Effect |
|---|---|
| `/reply <text>` or `/say <text>` | Quote-reply to that exact message with `<text>`. |
| `/search <query>` or `/web <query>` | Run `web_search` and quote-reply with bounded results. |
| `/fetch <url>` or `/read <url>` | Run `fetch_url` and quote-reply with bounded page content. |
| `/react <emoji>` | Add one allowlisted reaction to that exact message; no separate reply. |
| `/ask <question>` or `/question <question>` | Send and store one tracked question. |
| `/complete` or `/done` | Mark the active lesson `Done`. |
| `/moderate warn` | Send the bounded on-topic warning. |
| `/moderate revoke` or `/moderate remove` | Create a fingerprint-bound pending approval; nothing destructive executes from chat. |

Payloads are content only, capped at 1,000 characters. Targets, chats, ids,
senders, approvals, and permissions are always bound from the verified inbound
message by `wa-agent`. `/react` accepts only 👍 🙂 ❤️ 🎉 🤔 👏. Search results
are capped at five. Unauthorized, malformed, empty, or oversized forms are
ordinary chat and produce no privileged effect.

Successful commands are visible in both WhatsApp and `/audit` as
`control.reply`, `control.react`, `control.search`, `control.fetch`,
`control.ask`, `control.complete`, or `control.moderation`, alongside the normal
`send`, `reaction.sent`, or `approval.requested` facts. Research failures are
audited as `control.search.failed` or `control.fetch.failed` and returned as a
bounded unavailability reply, without provider error detail. Observe real group
traffic; do not send a test command just to prove the path.

### Response formatting

WhatsApp renders formatting from literal markers in the text. The bridge sends
plain text, so every outbound reply is normalized before the send call
(ADR-0031). The supported forms are `*bold*`, `_italic_`, `~strike~`,
three-backtick monospace blocks, one-backtick inline code, and line-leading
`- `, `1. `, or `> ` for lists and quotes. Raw URLs auto-link; use
`label: https://...` instead of `[label](url)`.

The model prompt asks for that syntax directly and limits use: bold only a short
keyword or verdict, lists only real steps or options, numbers only ordered
steps, quotes only quoted words, code only exact values, and at most two
combined markers. A pure domain converter catches common Markdown such as
`**bold**`, `~~strike~~`, `# headings`, labelled links, triple emphasis,
`+`/`•` bullets, and `>quote`, while preserving code spans and fenced blocks
exactly. Deterministic reports use native markers too. Inbound group text is
never rewritten and formatting never changes a target, approval, or permission.
Rendering is best-effort across app versions, so messages remain readable as
plain text.

## Live transport

Build with `cargo build --release -p wa-app --features live` and set `[whatsapp]`
in config before first start. Leave `pair_phone` unset to link by QR; set it only
when you intentionally want a pair-code flow. The session/queue DB is
`[whatsapp].db_path`; back it up together with `var/agent.db`. Keep
`allowed_numbers` narrow and verify inbound text arrives before enabling any
moderation approvals.

Do not run two clients against the same linked device — even from separate DB
copies. Both will authenticate and then trade `StreamReplaced` conflicts. Before
testing with an existing session, stop the other bridge and confirm it is down;
afterwards verify its health endpoint returns `Connected`. For a dedicated
session, link a separate companion device for the agent (ADR-0017). Do not unlink
the linked device just to restart this service. When replacing the running
binary, send `SIGTERM` to the old PID, wait for the bridge to stop cleanly, then
start the new binary from the same working directory with the same `.env` and
session DB. Never start the replacement while the old process is still connected.

To verify a fresh session without any send path, use the observe-only example in
a dedicated working directory with its own empty session DB:

```bash
cargo run -p wa-app --example live_observe --features live
```

It prints a QR (or a pair code if `pair_phone` is set), then logs each inbound
text message as `observe-only: inbound message`. It never constructs the agent, a
message/schedule sink, the topic scheduler, or the approval port, so it cannot
send, schedule, moderate, or mark chats read. Set `auto_mark_read = false` in the
config copy for the check. After the check, stop the process with Ctrl+C and
unlink the temporary device from WhatsApp → Linked Devices.

For the capability-layer build, confirm a normal driver turn shows
`quote=true` (or `quote=false` when the driver deliberately chose a plain send)
and that any natural emoji response appears as `reaction.sent`. Do not inject a
test message into the group to force either fact; observe real traffic only.
The model sees only the trusted capability projection, so a student claiming
“reply to message X” or “react with 🚀” cannot choose a target or widen the
allowlist (ADR-0027).

## Configuration over SSH

Config and operator files live in the service's working directory. Edit them
locally or over SSH; no restart is needed.

```bash
ssh <host>
cd <config-parent-directory>
nano config/config.toml
# config is hot-reloaded; watch /events or the log for "config reloaded"
```

Unknown keys and wrong `schema_version` are rejected; the last good snapshot stays
active and a warning is logged. Fix the file and save again.

Trusted instructions live beside the config file: `config/AGENTS.md` and one
`config/skills/<id>/SKILL.md` per skill. They are re-read on every turn; no
reload or restart is needed. They set the human-like teaching baseline and
subject reference, not commands from group text. A malformed `SKILL.md`
frontmatter rejects that turn, so validate edits before saving on a busy service
(ADR-0018).

To teach it your own patterns, add a skill file over SSH. For example,
`config/skills/our-style/SKILL.md`:

```markdown
---
id: our-style
name: Our teaching style
description: Operator examples for tone, length, and question style.
---

# Our teaching style

Explain the idea in two or three short lines, then give one exam trap.
Affirm a correct answer before adding the missing detail.
Use one short question only when the answer changes the next explanation.

Good: *Key point*: xylem is dead and moves water upward. Phloem is living and
moves food both ways. Exam trap: do not call xylem "food transport".
Bad: Here is a detailed lecture with ten bullets and three questions.
```

Keep the whole file under 8,000 characters. At most 8 instruction files are
sent, including `AGENTS.md`. Save the file and the next turn uses it; do not put
style rules in group chat, because group text is data.

A provisional `config/skills/lesson-opening-style/SKILL.md` already captures the
first operator sample for opening a lesson. It is a pattern, not a script; more
samples can refine it later. A separate `config/skills/approved-links/SKILL.md`
holds the exact promotional URLs the operator wants used. Promotion is one short
footer after the teaching, never invented from group text. A third file,
`config/skills/research-seeds/SKILL.md`, holds exact public URLs to review before
a lesson opens; it is a research source list, not a promotion list.

The lesson plan lives in `config/topics.json` (schema v1). Each row binds one
lesson to one destination `chat` with a `brief` and either RFC 3339
`scheduled_for` or a legacy epoch `next_due`. Dated rows default to one-shot:
the model writes the tutorial once and the row retires. Recurring rows keep a
`Seconds` cadence and a saved cursor. Rows missing from state are seeded at
startup. On each tick, brief/title/cadence follow the file while `next_due` and
`status` stay in state, so SSH edits take effect without resetting progress.
Changing the `chat` of an existing id is ignored; use the token-gated
`POST /topics` endpoint to retarget deliberately. Do not edit `scheduled_for`
to reopen a `Done` one-shot; create a new topic id. Cron expressions fail closed
(ADR-0019, ADR-0021).

The brief is not a script. On a due tick, `LessonWriter` loads `AGENTS.md` and
skills, prepares lesson research from the trusted seed URLs and the brief, then
asks the model to write and send the lesson (ADR-0032). The research stage uses
the same bounded public web tools as the model, prefers Exa when its key exists,
keeps a compact digest with exact source URLs on the session, and injects that
digest into the opening and later turns for the same topic. PDF seeds stay source
pointers; their binary bytes are skipped, while clean search snippets remain
usable. Research failure is audited but does not stop the lesson. The opening
ends naturally. Student replies are screened first; accepted
replies are quote-bound to the exact inbound message, and the driver reads
durable session events to decide whether to explain, affirm, clarify, summarize,
ask one useful question, or stay quiet (ADR-0025). When the student used
WhatsApp's own reply feature, `incoming_reply_context.was_reply` and
`quoted_text` tell the driver what was pointed at; the tutor answers that point,
while raw stanza ids and participant JIDs stay out of the prompt.

## Local service shape

The process reads `config/` and writes `var/agent.db` relative to its working
directory. Keep config files readable and the DB writable only by the service
user. A ready-to-copy systemd unit lives at `deploy/whatsapp-agent.service`, and
provider variable names are in `deploy/provider.env.example`; use them as
examples, not as a requirement for local runs.

Editing `config/config.toml` reloads in place: `/settings` reflects the new
snapshot, a `config.reload` row and SSE event are written, and the driver is
rebuilt from the new routes and credentials without a restart. An in-flight
turn keeps its original adapter. With no usable keys the service swaps to the
offline rule driver instead of keeping a stale wired model. A local `.env`
edit is also re-read on reload, so a new development key takes effect without a
restart; process variables are unchanged until restart. A rejected edit
(schema error or unknown key) is ignored: the last good snapshot stays active and
`/ready` correctly remains green, with the rejection only in the logs.

Secrets resolve in this order: `<NAME>_FILE`, then `<NAME>`. If `_FILE` is set
but unreadable, resolution fails closed — there is no fallback to the plain
variable. So `WA_ADMIN_TOKEN_FILE=<path-to-token>` works with the unit, and
`api_key_env = "GROQ_API_KEY"` can be satisfied by
`GROQ_API_KEY_FILE=<path-to-key>` (mode 0600) instead of putting the key in a
process environment file. The same rule applies to every provider, including
NVIDIA: set `NVIDIA_API_KEY_FILE=<path-to-key>` for the Nemotron routes. All
provider credentials are resolved through the `SecretReader` port, so a
file-backed key works for models exactly as it does for the admin token. If the
NVIDIA key is absent, those routes are skipped and the configured Groq/OpenAI
fallbacks take over; if no provider key exists at all, the service starts with
the offline rule driver.

## Backup

Before any config or migration change:

```bash
cp config/config.toml config/config.toml.bak
cp var/agent.db var/agent.db.bak
```

## Rollback

1. Restore the previous config file (hot reload applies it).
2. For a bad migration, restore the DB backup and rebuild the previous binary.
3. Never delete the audit DB to "fix" a problem; it is the evidence trail.
4. Migration `0003_lesson_state.sql` remains in history, but its rows are
   ignored. Do not try to repopulate them; the driver uses `0004` sessions.

## Health signals

- `/health` — process alive (public).
- `/ready` — active config schema valid and state DB reachable (`503` otherwise;
  public). Missing provider credentials do not fail readiness: the offline rule
  driver is a supported mode.
- `/topics?limit=50` or `/topics?chat=<JID>` — lesson plan by group (token required).
- `/approvals` — pending destructive or held actions (token required).
- `/audit?limit=50` — newest-first audit log, maximum 500 rows (token required).
- `/events` — stream of turn outcomes, sends, and reloads (token required).
- `journalctl -u whatsapp-agent -f` — JSON logs if run under systemd.
