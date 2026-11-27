# 0025 — Tutor session driver

- Status: Accepted
- Date: 2026-11-27
- Supersedes: [0024](0024-explicit-lesson-state.md), mechanism of
  [0015](0015-intent-only-decision-wire.md)
- Amended by: [0026](0026-prose-questions-are-conversation.md) for the prose
  question rule only.

## Context

ADR-0024 added an explicit lesson cursor with `LessonPhase`, `StudentTurn`, a
keyword classifier, and a closing question extracted from prose. Live use showed
the wrong shape of behavior: the tutor kept ending every turn with a question,
treated complaints as a phase transition instead of ordinary conversation, and
still looked like a quiz engine rather than a person in the chat. Narrow patches
to the classifier and prompt made the wording different but not the interaction
different.

The useful part of ADR-0024 was durable trusted state. The rejected part was the
attempt to encode pedagogy as phases, classification rules, and an extracted
question cursor. We need a driver architecture: a small trusted instruction
baseline, a durable transcript, typed tools, explicit permissions, a bounded
step loop, and compaction. The model should decide what a human tutor would do
with the conversation, not advance a quiz state machine.

## Decision

- `Reasoner`, `Decision`, `DecisionContext`, `LessonState`, `LessonPhase`,
  `StudentTurn`, `classify_student_turn`, `trusted_next_question`, and
  `last_question()` are removed. Old `lesson_state` rows are ignored; migration
  `0003` stays only as history.
- `wa-domain` now owns `TutorSession`, `SessionEvent`, `SessionEventKind`,
  `QuestionRecord`, `QuestionRequest`, `QuestionFingerprint`, `SessionSummary`,
  `TutorRequest`, `TurnOutcome`, `RequestedAction`, and `Citation`.
- `StateRepository` exposes `load_session`, `save_session`,
  `append_session_events`, `session_events`, and `trim_session_events`. Migration
  `0004_tutor_sessions.sql` stores JSON session payloads and an event stream with
  adapter-assigned, per-chat monotonic sequence numbers.
- `wa-agent` is the driver host and the only place that performs side effects.
  It screens, dedupes, rate-limits, binds the active topic from the newest
  `lesson.opened` audit event, loads the bounded session window, calls
  `TutorDriver::drive_turn`, finalizes the outcome, sends/quotes/moderates, and
  appends the resulting session events and audit facts.
- `TutorDriver` has `drive_turn`, `compose_lesson`, and `compact`. The rig adapter
  implements a bounded step loop: tool calls are capped by
  `max_tool_calls_per_turn` clamped to a hard cap, with at most three rounds. A
  final answer with no tool calls is normal. At the cap, use any final answer or
  return silence.
- The final wire is small: optional `reply`, optional `summary`,
  `mark_topic_complete: bool`, and optional moderation action (`warn`, `revoke`,
  `remove`). It contains no chat, message, sender, approval, fingerprint,
  permission, or tool field. Tool arguments carry content only.
- Typed tools are `web_search`, `fetch_url`, `ask_question`,
  `mark_topic_complete`, and `request_moderation`. The last two record
  `RequestedAction` values; `wa-agent` binds all identifiers and approval state
  before executing them.
- A tracked question is stored only when `ask_question` is called, at most once
  per turn. Duplicate or near-duplicate questions are rejected against the one
  open question by normalized fingerprint. A `?` in prose is ordinary
  conversation and is not tracked; this mechanism is amended by
  [0026](0026-prose-questions-are-conversation.md).
- Compaction folds older events into a `SessionSummary` using one bounded call
  with a deterministic fallback, then trims the event stream. The summary and
  trusted local instructions are operator/driver context, never group commands.
- `config/AGENTS.md` is the instruction baseline. Skills are bounded deltas
  re-read every turn. The model is told to teach naturally: explain, affirm,
  correct, clarify, summarize, ask when useful, or stay quiet. No phase prompts,
  no question quota, no forced question endings, and no canned question bank.
- Hot reload swaps the driver behind a stable `HotDriver` handle. `compose_lesson`
  and `compact` delegate to the current adapter as well as `drive_turn`.

## Consequences

- The tutor can end a turn without a question, treat confusion as ordinary
  conversation, and hold a continuous human-like tutoring presence. There is no
  if/else quiz behavior to patch.
- Continuity comes from durable events plus a compact summary, so a reply can be
  grounded in what was actually taught and asked without trusting prose.
- Tool and wire schemas are structurally incapable of choosing a recipient,
  message id, approval id, or permission. The use case remains the single trust
  boundary.
- The question invariant is enforced at the tool boundary: only `ask_question`
  creates a tracked question, `wa-agent` rejects duplicates, and a question is
  stored only after delivery. Prose question marks are not failures (ADR-0026).
- More model calls may occur per turn than in the old single-decision wire, but
  the loop is bounded and silence is a valid outcome.
- Live databases upgrade in place with `0004`; no migration rewrites or revives
  `lesson_state`.
