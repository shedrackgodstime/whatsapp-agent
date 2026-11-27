# 0024 — Explicit lesson state

- Status: **Superseded by [0025](0025-tutor-session-driver.md)**
- Date: 2026-11-27

> Historical record only. The phase/`StudentTurn` classifier and the extracted
> `last_question` cursor were rejected: they produced quiz-cadence behavior and
> still forced a question at the end of a turn. ADR-0025 keeps the useful idea —
> durable, trusted state — but replaces the mechanism with a session event stream
> and typed `ask_question` tool. Do not implement anything below.

## Context

A dated topic brief tells the tutor what to open. It does not tell the tutor
where the lesson stands after the student replies. The model was left to infer
the current question from recent chat text, and live testing exposed the
failure: after a Newton's Laws tutorial it repeated the opening, drifted back to
Transport in Plants, and claimed it could not track quoted replies.

Conversation history alone is not a lesson cursor. It is a bounded transcript,
it may contain several topics, and the newest tutor turn is not always a
question. The tutor needs an explicit, durable record of the active topic, the
question it last asked, and the student's latest answer.

## Decision

- `LessonState { topic_id, current_question, last_student_answer, phase }` is a
  domain type. It is application state written by the use case, never by model
  output. `phase` is `checking` for answer-and-question turns and `explaining`
  when the tutor was asked to clarify.
- `StudentTurn` is a trusted pedagogical classification derived by a pure policy
  function from the screened inbound text. Confusion and pacing feedback map to
  `NeedsExplanation`; genuine answers map to `Answer`. It can only change how the
  tutor teaches; it cannot select a chat, tool, approval, or topic.
- `StateRepository` exposes `load_lesson_state(chat)` and
  `save_lesson_state(chat, state)`, implemented by the in-memory and SQLite
  adapters and covered by the shared state contract.
- SQLite migration `0003_lesson_state.sql` stores one JSON payload per chat with
  an `updated_at` column. Existing databases upgrade in place.
- Opening a topic writes `topic_id` and the closing question extracted from the
  tutor's own message. A successful reply writes the current topic (or keeps the
  existing one), the new closing question, and the student's answer.
- `DecisionContext.lesson_state` carries the cursor to the reasoner. The
  rig adapter sends it as `trusted_lesson_state` and instructs the model to
  continue from it rather than repeat the opening tutorial.
- On a `NeedsExplanation` turn the runner marks the cursor `explaining`, tells
  the reasoner to teach with one worked example and ask no question, and refuses
  to store a question from that reply. The next genuine answer resumes
  `checking` with one fresh question. This breaks the question loop observed in
  live history, where the tutor kept quizzing a student who said they were tired
  of endless questions.
- When a group has no state row (for example, a database created before this
  feature), the runner reconstructs a cursor from the newest `lesson.opened`
  audit event and the most recent tutor question in bounded history. This keeps
  an upgraded live group on its current lesson instead of resetting it.
- Only the question text is stored, capped in length. Group text cannot set the
  topic id, overwrite the cursor, or choose a recipient.

## Consequences

- The tutor has a small, inspectable "mind": operators can read the current
  topic and question directly from SQLite or the audit trail.
- Topic drift and repeated openings become state bugs with deterministic tests,
  not prompt-quality guesses.
- The state contract fails if either adapter loses the current question or fails
  to update an existing row.
- Storing a question is not the same as understanding an answer. The model still
  judges the student's reply; the cursor only fixes *which* question it is
  answering.
- The explanation classifier is deliberately narrow and keyword-based. It is a
  safety-preserving teaching hint, not natural-language understanding; new
  phrasing may need new markers.
