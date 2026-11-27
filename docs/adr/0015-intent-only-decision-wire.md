# 0015 — Intent-only decision wire

- Status: Accepted
- Date: 2026-11-26

## Context

Group messages are untrusted input and model output is untrusted too. A model
that can emit a `Decision` with a chat ID, message ID, or tool name could send to
the wrong chat, revoke the wrong message, or invent a destructive action. The
agent already has trusted values in `DecisionContext`: the inbound chat, the
inbound message ID, the current time, and a task classification derived from
explicit slash commands.

## Decision

- The model-facing JSON schema contains **intent only**: reply, schedule,
  moderate, reject, or noop, plus bounded arguments such as text and delay.
- The schema has no `chat`, `message`, `sender`, `tool`, or provider field.
- `wa-llm::rig_adapter` binds every identifier from `DecisionContext` after the
  reply is parsed. Extra fields in model output are ignored.
- Task routing is trusted classification (`wa-domain::policy::classify_task`);
  prose in a group message can never select a model or a tool.
- Replies are trimmed and capped at WhatsApp's 4000-character limit; schedules
  are capped at 30 days. Empty text or zero delay becomes `Decision::Noop`.
- Parse/schema failures and provider errors fail closed. Destructive intents
  still pass `policy::requires_approval` before execution.

## Consequences

- A model cannot cross-chat send, invent a target, or call a tool by name.
- Adding a model-callable tool requires a new ADR with explicit approval gates,
  not just a new enum variant.
- The adapter owns the boundary between untrusted model JSON and trusted domain
  decisions; tests assert the schema never leaks identifier fields.
