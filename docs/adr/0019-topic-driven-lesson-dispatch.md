# 0019 — Topic-driven lesson dispatch

- Status: Accepted
- Date: 2026-11-26
- Scope note: ADR-0021 supersedes this record's "send the stored body" clause.
  The row is now a trusted brief; `LessonWriter` asks the model to write the
  lesson. The scheduling, allowlist, and cursor rules below still hold.

## Context

Stored topics existed, but the only running scheduler dispatched explicit
`send_at` jobs. Nothing read a topic's `next_due`, so recurring lessons had to be
driven by an external process that watched chat messages and chose recipients
from conversation context. That made the lesson plan depend on inbound text,
kept schedule state outside the service, and produced repeated sends after
restarts.

The service needs one in-process "brain" that decides what lesson goes to which
group and when, while group text remains data rather than a command channel.

## Decision

- A `Topic` is the complete scheduling unit: `id`, destination `chat`, `title`,
  `body`, `cadence`, `next_due`, and `status`. The group is only a destination;
  no recipient is inferred from messages or model output.
- `StateRepository` gains `list_due_topics(now, limit)` and `advance_topic(id,
  next_due, status)`. Both in-memory and SQLite adapters implement them and the
  shared conformance suite exercises due-only reads and done-topic behavior.
- `wa-config::FileTopicSource` reads an operator-authored `topics.json`
  (schema v1) with strict bounds: 64,000 characters per file, at most 200
  topics, 2,000 characters per body, unique ids, positive cadence, and a valid
  destination chat. Unsupported cron cadences fail closed.
- `wa-scheduler::TopicScheduler` runs a bounded loop: read due topics, apply
  `Settings.allowed_chats`, send the stored body to the stored chat, append an
  audit event, then advance the cursor. The cursor moves only after a successful
  send; a failed send stays due and can retry on the next tick.
- Recurring lessons remain `Pending` with `next_due = now + cadence`. `Done` is
  reserved for explicit retirement, so a retired topic never becomes due again.
- At startup `wa-app` seeds topics that are not already in state. On every tick
  the trusted file is reconciled into state: body, title, and cadence follow the
  file, while `next_due` and `status` stay owned by state. A restart never
  resets or repeats a lesson, and SSH edits to lesson content take effect on the
  next tick without a reload.
- `GET /topics` lists all lessons (bounded) or filters by `chat`;
  `POST /topics` validates and saves one lesson behind the admin token.

## Consequences

- Lesson dispatch is fully in-process and survives restarts through SQLite.
- Multiple groups are handled by one row per lesson per destination; adding a
  group means adding rows, not changing code or prompting a model.
- Group messages cannot reorder, retarget, or rewrite a lesson. They only reach
  the reasoner after the existing screening and rate-limit path.
- `Cadence::Cron` is deliberately rejected until a cron parser is added; there
  is no silent fallback to a tight retry loop.
- Destination changes in the file are ignored for existing ids; retargeting a
  lesson requires a deliberate control-plane write so group text and accidental
  file edits cannot move a lesson to another chat.
- Reconciliation reads the bounded file on each tick. A malformed file fails
  that tick closed and leaves the last good state in place.
