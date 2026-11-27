# 0030 — Executable operator tool commands

- Status: Accepted (response presentation refined by [0031](0031-outbound-whatsapp-native-presentation.md))
- Date: 2026-11-27
- Builds on: [0025](0025-tutor-session-driver.md), [0027](0027-whatsapp-capability-projection.md), [0028](0028-deterministic-chat-audit.md), [0029](0029-capability-conversation.md)

## Context

ADR-0029 made the operator's capability catalog trustworthy, but a catalog alone
does not prove the agent can use its tools. The operator must be able to command
the real safe tools from the WhatsApp group and see the effect: quote-reply to
the current message, run web research, add an allowlisted reaction, store one
tracked question, complete the active lesson, or request moderation. General
group text must remain data, and destructive actions must keep their approval
gate.

## Decision

- `wa-domain::policy::ControlCommand` gains content-only executable variants:
  `Reply`, `React`, `Search`, `Fetch`, `Ask`, `Complete`, and `Moderate`. Each
  payload is bounded by `CHAT_TOOL_ARG_MAX_CHARS`; reactions use only the
  allowlist from ADR-0027 and moderation uses only `warn`, `revoke`, or `remove`.
- Exact commands are parsed only for a sender verified by
  `policy::is_control_sender` against the hot-reloadable `control_senders` list:
  `/reply|/say <text>`, `/search|/web <query>`, `/fetch|/read <url>`,
  `/react|/reaction <emoji>`, `/ask|/question <text>`, `/complete|/done`, and
  `/moderate|/mod warn|revoke|remove`. Unauthorized, empty, oversized, or
  malformed forms fall through to ordinary chat; they do not reveal an error to
  a non-operator.
- Commands are handled in `wa-agent` before the model. The model cannot see,
  rewrite, suppress, or retarget them. Every chat, message id, sender, approval,
  and question fingerprint is bound from the verified inbound message and local
  state. Payloads never contain identifiers, permissions, approval selectors, or
  targets.
- Research leaves `wa-agent`. `TutorDriver::run_research(ResearchCommand)` routes
  `/search` and `/fetch` through the same adapter-owned `ToolExecutor` the model
  uses. `wa-llm` owns HTTP and the SSRF guard; `wa-agent` owns delivery. The
  hot-swappable driver forwards `run_research` to the current adapter, so a
  config reload does not strand the command path.
- `/reply`, `/search`, `/fetch`, `/ask`, `/complete`, and `/moderate` produce a
  bounded quote-bound reply where a reply is useful. `/react` produces only one
  reaction to the current message. A question is stored only after its reply was
  delivered; revoke/remove create fingerprint-bound pending approvals and never
  execute a destructive bridge call from chat.
- The trusted prompt tells the model that, for the configured operator, a
  natural request to reply, react, search, fetch, ask, complete, or moderate is
  trusted intent for the matching safe tool. The model must call that tool
  instead of claiming it cannot. Exact slash forms are handled by the runtime
  before the prompt runs. Non-operators get generic capability talk and no
  operator command list.
- Every successful command writes a specific audit kind (`control.reply`,
  `control.react`, `control.search`, `control.fetch`, `control.ask`,
  `control.complete`, `control.moderation`) plus the normal send/reaction/approval
  facts. `/audit` includes these kinds in its bounded status window.

## Consequences

- The operator can prove real execution from the group: the tool effect appears
  in WhatsApp and in `/audit`; the deterministic report cannot be softened by a
  model refusal.
- The model path and the explicit command path share one safe research
  implementation and the same target-binding rules, so they cannot drift into
  different permission postures.
- Only the current message is targetable. Raw ids, older messages, shell, SSH,
  local file execution, edit/delete, unlink/pairing, pin/mute/archive, status,
  polls, locations, and contact cards remain unavailable from WhatsApp.
- Research failure is audited and returned as a bounded unavailability reply;
  provider error detail is capped at 300 characters before it can reach chat.
- Tests cover execution, quote/reaction binding, one tracked question, topic
  completion, approval-only moderation, failed research, unauthorized and
  malformed fall-through, and the operator prompt rule. No test message is sent
  to the live group; real traffic is observed only.
