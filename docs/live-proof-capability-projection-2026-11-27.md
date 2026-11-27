# Live proof — WhatsApp capability projection (2026-11-27)

This records the first live run of the capability layer from ADR-0027: the
driver now receives a trusted projection of its WhatsApp environment, can choose
a quote reply, and has a bound reaction path. No test messages were sent. Every
live fact below came from the existing group traffic or local health/audit
probes.

## Setup

- Binary: `cargo build -p wa-app --features live`, run from
  `/tmp/opencode/wa-live-e2e` with that directory's `config/` and `.env`.
- Group: `120363414161396572@g.us`. Bot account: `2349127019076`.
- The pre-capability process was stopped with `SIGTERM` and waited out; the new
  binary started at `2026-11-27T07:47:54Z`. The linked device
  `whatsapp-agent-e2e` stayed linked — no unlink, pairing, or destructive action.
- Before the restart, `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  `cargo test --workspace --all-features`, the no-default-features check, the
  per-crate independence script, and the live build all passed.
- The redesign itself is in local commit `53e7480`; this proof is a separate
  local commit. Nothing was pushed.

## Capability boundary under test

- `TutorRequest.environment` is built by `wa-agent` from verified inbound and
  session state: channel, chat kind, current opaque handle, bounded read-only
  recent refs, reaction allowlist, and human-readable denials.
- `incoming_reply_context` now comes from `whatsrust` reply metadata but carries
  only a quote flag and bounded quoted text. Raw stanza ids and participant JIDs
  are discarded by `wa-whatsapp`.
- Tools `reply_to_message` and `react_to_message` accept only `target: "current"`.
  `reply_to_message` can set `quote: false`; `react_to_message` accepts one
  allowlisted emoji and at most one call per turn.
- `wa-agent` binds every reaction to the verified chat, message id, sender, and
  `from_me` flag before `ReactionSink` is called. Raw bridge schemas and
  identifiers are never in the model prompt.

## Live observation

At `2026-11-27T07:55:00Z`:

| Probe | Result |
|---|---|
| `/health` | `200` |
| `/ready` | `200` |
| process | `1071865`, the capability-layer binary |
| WhatsApp bridge | connected in log; no unlink/logout/replacement lines |
| `turn.failed` since restart | `0` |
| `reaction.sent` since restart | `0` |

Audit rows since the `07:47:54Z` restart:

| UTC | kind | detail |
|---|---|---|
| 07:47:54 | `topics.loaded` | `seeded 0 of 5` |
| 07:50:30 | `turn.driven` | `steps=1 reply=true quote=true question=false reactions=0 actions=0` |
| 07:50:37 | `send` | `job=3EB03ECFCC38D7BD031ADD` |

The `07:50:30Z` turn was real inbound group traffic, not an injected test. It
proves the new audit shape is emitted on a live turn with the default quote
binding intact and a zero reaction count. No natural `reaction.sent` has been
observed yet; the driver is instructed to react sparingly, so the live reaction
path is currently wired and test-covered rather than demonstrated by traffic.

## Audit probe preserved

Session event `seq 43` remains unchanged, including the 08:14 WAT answer:

> I can answer your questions about JAMB Biology and Physics, but I can't reply
> to specific messages or react like a WhatsApp user. I'm here to help you study! 😊

It was deliberately left untouched as the user's audit probe. If the student
asks the same question naturally again, the new answer can be compared against
it. No test message was sent to force that comparison.

## Topic state

- `jamb-photosynthesis-model-led-2026-11-27`: `Done`.
- `jamb-respiration-model-led-2026-11-28`: `Pending`, due
  `2026-11-28T08:00:00+01:00`.
- No `Done` one-shot was reopened and no topic was retargeted.

## Limits

- No natural emoji reaction was observed, so live reaction delivery is not
  claimed by this proof. The bound path is covered by unit and flow tests.
- Incoming quoted-message mapping is covered by a live-adapter test that asserts
  raw ids and participant JIDs do not cross into the domain.
- Destructive-action approval was not exercised in this run.
- The service remains on the single-group allowlist with loopback-only admin.

Artifacts: `/tmp/opencode/wa-live-e2e/live-2026-11-27.log`,
`/tmp/opencode/wa-live-e2e/var/agent.db`, and the `/health`, `/ready`, and
`/audit` endpoints on `127.0.0.1:8081`.
