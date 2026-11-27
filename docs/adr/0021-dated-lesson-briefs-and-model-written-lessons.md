# 0021 — Dated lesson briefs and model-written lessons

- Status: Accepted
- Date: 2026-11-26
- Supersedes in part: ADR-0019 (only the "send the stored body" clause)

## Context

ADR-0019 made one in-process scheduler own lesson timing and destination, but the
stored `body` was the exact message sent to the group. That reduced the model to
a reply bot and required an operator to pre-write every question. The operator's
instruction is different: topics are listed with dates and times; when a topic
becomes due it is fed to the model, which writes the tutorial, sends it, waits
for a reply, and then teaches from the conversation.

A fixed question bank was tried and rejected. It produced numbered, scripted
Q/A and prevented the model from judging an answer or choosing the next
question from the subject matter.

## Decision

- `topics.json` rows carry an RFC 3339 `scheduled_for` (or the legacy epoch
  `next_due`) plus a `brief`. The brief is a trusted lesson plan, not a script.
- Dated rows default to `one_shot: true`. The scheduler opens them once, then
  retires them; recurring rows still use a positive cadence and a saved cursor.
- `wa-scheduler` owns **when** a lesson opens and **which** group receives it.
  It never composes message text.
- `wa-domain::ports::LessonWriter` owns **what** is said. `Agent` implements it
  by rechecking `allowed_chats`, holding the chat lock, loading trusted skills
  and recent turns, calling `Reasoner::compose_lesson`, sending the result to
  the stored chat, recording a tutor turn, and auditing `lesson.opened`.
- A model/tool failure is deferred by a bounded delay instead of retried every
  second. An empty lesson is an error and no send is produced.
- `config/skills/question-bank/SKILL.md` is removed. `jamb-tutor` holds reference
  facts and research policy; `lesson-driver` holds the reasoning protocol. The
  model writes all wording and questions from the brief plus history.

## Consequences

- SSH edits to `scheduled_for` move a pending dated topic; edits to a recurring
  topic's content take effect without resetting its cursor. A `Done` topic
  cannot be reopened by editing the file.
- The model cannot choose a time, a chat, a message id, or an approval. Those
  stay in trusted domain data.
- Lessons are now variable and model-written, so the audit trail records
  `lesson.opened`/`lesson.blocked` with the topic id and send job rather than a
  stored body hash.
- Reply quality depends on the provider accepting a tool-capable completion; a
  provider that cannot follow the protocol still produces plain text, and
  fail-closed parsing prevents an invalid lesson from being sent.
- Every `Reasoner` wrapper in the composition root must delegate `compose_lesson`,
  not just `decide`. The hot-reload handle inherited the trait's offline default
  during live validation and echoed the brief verbatim until the delegation was
  added; the regression test swaps adapters and checks the lesson writer too.
