# Live proof — 2026-11-26

This record is from a real linked device on this PC, sending to **AI Test Group**
(`120363414161396572@g.us`). No external orchestrator was involved. The binary
was built with `cargo build -p wa-app --no-default-features --features live`, so
the offline `RuleReasoner` chose replies while `TopicScheduler` drove lessons.

## Guardrails active during the run

- `allowed_chats = ["120363414161396572@g.us"]` — no other chat could be sent to.
- `require_approval = ["send_message"]` — inbound replies were held for approval.
- `auto_mark_read = false` — group messages were data, not commands.
- Dedicated linked device `whatsapp-agent-e2e` with its own session DB.
- One operator-authored topic, `live-proof-kinematics`, cadence 60 seconds.

## Evidence from the real WhatsApp session DB

Rows in `outbound_queue` for the test group:

| id | UTC send time | body | status |
|---:|---|---|---|
| 1 | 18:36:49 | lesson 1 | sent |
| 2 | 18:42:18 | lesson 1 | sent |
| 3 | 18:44:55 | lesson 1 | sent |
| 4 | 18:45:55 | lesson 1 | sent |
| 5 | 18:46:55 | lesson 2 (edited) | sent |
| 6 | 18:47:55 | lesson 2 | sent |
| 7 | 18:48:55 | lesson 2 | sent |
| 8 | 18:54:10 | lesson 2 | sent |
| 9 | 18:55:10 | lesson 2 | sent |
| 10 | 18:56:10 | lesson 2 | read |
| 11 | 18:57:10 | lesson 2 | read |
| 12 | 19:01:16 | lesson 2 | sent |
| 13 | 19:02:16 | lesson 2 | delivered |
| 14 | 19:03:46 | approved reply: `tutor: approval test trigger` | read |

The first two sends happened during the initial broken runs; rows 3–7 are one
stable process with four exact 60-second sends and no duplicate tick. Rows 8–11
are after the runtime-stack fix, with no environment override.

## What was actually proven

- `topic.sent` audit events appeared for every lesson delivery.
- `GET /topics` showed `next_due` advance after each successful send.
- No extra send occurred between due times; cadence was respected.
- Editing `topics.json` from lesson 1 to lesson 2 changed the body on the next
  tick while `next_due` stayed unchanged.
- Clean restart did not resend immediately. It waited for the saved due time and
  then sent exactly once.
- Inbound group text (`tutor: Bot ready?`) produced `decision` and
  `approval.requested` audit events. No reply was sent because `send_message`
  requires approval.
- `/health`, `/ready`, `/topics`, `/audit`, and `/events` all answered with the
  admin token while the live session was connected.

## Limits found and closed

- The config watcher reloaded on `Access` events; its own read of `config.toml`
  caused a self-sustaining loop. It now only reacts to content events and ignores
  no-op changes (ADR-0020).
- `changed()` cloned a stale `watch::Receiver`, replaying notifications. It now
  uses one shared receiver (ADR-0020).
- The live bridge overflowed Tokio's default worker stack. The composition root
  now sets a 32 MiB worker stack explicitly (ADR-0020).

## Approval-execution proof

After the topic run, the lesson was retired with `status: "Done"` so only the
approval path could send. A text trigger from another account in the group
produced this decision and held approval:

- Approval id: `wa-741725-1795719675960483789-6`
- Action: `SendMessage { chat: 120363414161396572@g.us, text: "tutor: approval test trigger" }`
- `POST /approvals/{id}/approve` with a tampered fingerprint returned **400**.
- The same endpoint with the exact fingerprint returned **200** and audited
  `approval.executed` at 19:03:46 UTC.
- Replaying the same approval returned **400** — single-use held.
- The real outbound row was id 14 in `outbound_queue`, delivered and read in
  **AI Test Group** with exactly that body.
- A self-owned message in the same run was rejected with `screen.reject:
  SelfOwned` before reasoning.

## Still not exercised

- `Cadence::Cron` is still rejected; only `Seconds` is supported.
- Multi-group fan-out was not tested in this run; the allowlist was deliberately
  narrowed to one group.
- `POST /approvals/{id}/deny` was not exercised with a real pending approval.

Live artifacts: `/tmp/opencode/wa-live-e2e/app.jsonl`,
`/tmp/opencode/wa-live-e2e/pairing.log`, and
`/tmp/opencode/wa-live-e2e/var/whatsapp.db`.
