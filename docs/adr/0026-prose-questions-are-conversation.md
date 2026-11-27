# 0026 — Prose questions are conversation

- Status: Accepted
- Date: 2026-11-27
- Amends: [0025](0025-tutor-session-driver.md) — prose question rule only

## Context

ADR-0025 made `ask_question` the only way to store a tracked question, which is
correct. It also made every `?` in a final reply a hard invariant violation: the
rig adapter gave one bounded revision, then failed the whole turn if the model
still wrote a question mark.

Live testing with real students exposed the wrong trade. Two genuine turns were
dropped:

- “So what else on Newton Law?”
- “Can you tell me last 5 messages?”

The model wrote natural replies containing `?` — a quoted question, a closing
“anything else?” — but did not call `ask_question`. The revision path did not
remove the punctuation, so the reply was discarded even though the prose was
useful and human. There was no send, no session event, and only a log warning.
Silence is a valid driver decision, but this was not a decision: it was punctuation
fail-closed.

Tightening the wording again would be another patch to a rule with the wrong
shape. The invariant belongs on **tracked questions**, not on the `?` character.

## Decision

- `ask_question` remains the only source of a tracked question. It may be called
  at most once per turn. Duplicates and near-duplicates are still rejected by
  normalized fingerprint against the one open question, and a question is stored
  only after its reply was delivered.
- A question mark in `reply` prose is ordinary WhatsApp conversation. It is
  preserved in the reply and stored as a `TutorMessage` event, but it never
  becomes an open question and never triggers a revision or a failed turn.
- The model is still instructed to call `ask_question` when it wants a student's
  answer recorded, to avoid two questions at once, and to end naturally. Those
  are behavior instructions, not structural gates.
- The bounded revision path and its “reply still contains a question” error are
  removed from `wa-llm`. A turn now fails only for a genuinely unusable wire,
  provider failure, or tool-budget ceiling with no final text.
- Any driver failure that does occur is audited as `turn.failed` in `wa-agent`,
  so an operator sees it in `/audit` and on `/events` rather than only in logs.

## Consequences

- Natural replies are no longer lost for typing a `?`. Quoting a student, asking
  a rhetorical question in an explanation, and casual closers all work.
- The one-open-question guarantee is narrower but exact: it covers questions the
  tutor actually wants answered and tracked. Untracked prose questions cannot
  compete for the single question slot or be deduplicated.
- A model can still ask two questions in prose. The prompt discourages it, and
  doing so does not corrupt durable state. This is the deliberate cost of not
  policing punctuation.
- Live behavior is unchanged for `ask_question`, duplicate rejection, approval
  binding, quote replies, and scheduled lessons.
