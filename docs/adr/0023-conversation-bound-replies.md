# 0023 — Conversation-bound replies

- Status: Accepted
- Date: 2026-11-26

## Context

Students reply to a tutorial, and the tutor must answer the exact message they
sent. WhatsApp quote replies require a chat id and a message id. Earlier flows
asked the model for routing data or searched history from prose, which let an
untrusted message influence where a reply went and made repeat questions likely.

## Decision

- `ConversationTurn { speaker, text, at }` is a domain type. `StateRepository`
  exposes `recent_turns(chat, limit)` and `append_turn(chat, turn)`, implemented
  by both in-memory and SQLite adapters with a shared conformance check.
- Every accepted inbound message is appended as `Speaker::Student` before
  reasoning. Lesson openings and sent replies are appended as `Speaker::Tutor`.
  Reads are bounded to a small window (12 turns in `Agent`).
- The newest student text is supplied to the reasoner as untrusted data together
  with the prior history. Group text cannot name a tool, URL, recipient, chat,
  message id, or approval.
- The model returns only intent and text. `Agent` binds `Decision::Reply` to
  `context.inbound.chat` and builds `SendRequest.replying_to(&inbound)`, so the
  quote target comes from the verified inbound event, never from model output
  or conversation prose.
- Lesson composition also receives the same history, letting the model judge an
  answer and avoid repeating a question it has already asked.
- Per-chat serialization keeps an opening tutorial and a student reply from
  racing; allowlist and rate-limit checks still run before reasoning.

## Consequences

- Quote replies point at the exact student message, with a deterministic
  `reply_to_id` that operators can verify in the transport queue.
- The model cannot retarget a reply, and a student cannot smuggle a recipient or
  message id through chat text.
- Old conversation noise is bounded, so prompts stay small and the tutor follows
  the current lesson rather than stale instructions.
- Migration `0002_conversation_turns.sql` adds durable history; older databases
  upgrade in place, and the in-memory adapter behaves identically for tests.
