# Model-led live proof — 2026-11-26

This is the real-device proof that a dated topic becomes a **model-written**
tutorial, the service waits for a student reply, and the next answer is a
quote reply anchored to that exact student message.

It ran on this PC with the linked device `whatsapp-agent-e2e`, sending only to
**AI Test Group** (`120363414161396572@g.us`). No external orchestrator was
involved. The binary was built with `cargo build -p wa-app --features live`
(rig enabled by default) and drove the NVIDIA Nemotron route through the
in-process `RigReasoner`.

## Guardrails active during the run

- `allowed_chats = ["120363414161396572@g.us"]` — no other chat could be sent to.
- `require_approval` contains only destructive actions; ordinary replies were
  not held for approval.
- `auto_mark_read = false` — group text stayed data, never a command channel.
- One linked device with its own session DB; the device was **not** unlinked.
- Topic rows were operator-authored; the model could not create, retarget, or
  reschedule one. `group_chat` was trusted context, not a model-selected field.

## What fired

A control-plane topic `jamb-transport-model-led-v6-proof` was saved at
21:03:17Z with `next_due = 2026-11-26T21:04:32Z` and `one_shot = true`. At the
due tick the scheduler logged `lesson.opened` and `topic.sent`, and the model
wrote this opening (outbound row **37**, 21:04:36Z):

> Transport in plants is vital for life, moving substances throughout the organism.
>
> Xylem moves water and mineral salts upwards, from roots to leaves.
> Phloem moves organic food (sugars) from leaves to all parts, both up and down.
>
> The water path is: Soil → Root Hair → Cortex → Endodermis → Xylem → Stem → Leaf → Stomata.
>
> Transpiration, the loss of water vapour through stomata, is the main driving force for water movement in tall trees.
>
> Exam Trap: Remember, while xylem transports water, it *also* transports dissolved mineral salts; it is not just water transport.
>
> What is the primary structural feature of xylem vessels that helps them withstand the negative pressure created by transpiration pull?

This is a tutorial written from the brief, not the brief echoed back. The v6
log records `lesson request built messages=1`, confirming the writing rules and
brief reached the model in one user turn.

A student then replied from account `2348106356842`, quoting the bot message
`3EB04C1D4D6F53672EC701`:

> Their walls are thickened with lignin and they have no end walls, so the hollow tubes resist collapse under transpiration pull.

The model judged that answer and sent the next teaching step (outbound row
**38**, 21:05:32Z):

> Correct. The lignified, hollow structure of xylem vessels is key to resisting the negative pressure from transpiration pull.
>
> Phloem transport is driven by pressure flow, not solely by transpiration pull like xylem.
>
> What is the primary difference in the living status of xylem vessels versus sieve tube elements in phloem?

The transport queue records `reply_to_id = 3EB01EF85AC886BB769898`,
`reply_to_sender = 2348106356842`, and `has_quoted_message = true`. The chat and
quote target came from the verified inbound event; the model supplied only the
intent and the text.

## Audit trail

| UTC | kind | detail |
|---|---|---|
| 21:03:17 | `topic.saved` | `jamb-transport-model-led-v6-proof` |
| 21:04:32 | `topic.sent` | `jamb-transport-model-led-v6-proof -> 120363414161396572@g.us` |
| 21:04:36 | `lesson.opened` | `jamb-transport-model-led-v6-proof job=37` |
| 21:05:32 | `decision` | `Reply { chat: ChatId("120363414161396572@g.us"), text: "Correct. …" }` |
| 21:05:39 | `send` | `job=3EB02593791A86BFC63831` |

The topic then retired to `status = "Done"` with a far-future cursor; no timer
repeated the opening.

## Bug found and closed during this proof

Rows 31–36 were earlier proof attempts whose opening text was the raw brief.
Two distinct causes were found:

1. The first prompt put the writing rules in rig's `.preamble()` (a separate
   system message). NVIDIA's chat gateway did not reliably apply that array-form
   system content, so the model often treated the brief as the answer. The
   rules now share the same user turn as the brief. A regression test asserts
   the lesson request has exactly one user message and contains
   `Return only the message text`.
2. The real cause of the repeated echo in the live binary was the composition
   root's `HotReasoner`: it implemented `decide` for hot reload but inherited
   `Reasoner::compose_lesson`'s default, which returns `topic.body` verbatim.
   `HotReasoner` now delegates `compose_lesson` to the current adapter, with a
   test that swaps reasoners and observes the new lesson writer immediately.

Direct NVIDIA completions with the exact combined prompt produced a tutorial,
which isolated the second cause from the prompt itself.

## Research tools

`web_search` and `fetch_url` stayed bounded and read-only. No live tool call was
observed in this proof; the model answered from the brief and trusted skills.
The tool loop (including tool-result feedback and unknown-tool fail-closed
behaviour) is covered by `wa-llm` tests. No secret values appeared in any log.

## Scheduled topics still pending

The checked-in `config/topics.json` contains the operator's dated plan:

| UTC due | topic |
|---|---|
| 2026-11-26T20:36:00Z | Transport in Plants (opened in v1, now `Done`) |
| 2026-11-27T07:00:00Z | Photosynthesis |
| 2026-11-28T07:00:00Z | Respiration |

## Limits of this proof

- Cron cadences are still rejected; only `Seconds` is supported.
- Multi-group fan-out was not exercised; the allowlist is deliberately one group.
- Destructive-action approvals were not exercised here; see the earlier
  [scripted live proof](live-proof-2026-11-26.md) for that path.
- Live web-tool invocation was not observed, so that remains test-covered only.

Artifacts: `/tmp/opencode/wa-live-e2e/final-{topics,audit,events,replies,health,ready}.json`,
`/tmp/opencode/wa-live-e2e/final-lesson.log`, and
`/tmp/opencode/wa-live-e2e/lesson-model-led-v6.log`.
