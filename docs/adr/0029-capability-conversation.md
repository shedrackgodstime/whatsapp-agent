# 0029 — Operator capability conversation

- Status: Accepted (clarified 2026-11-27: ordinary chat never commands tools)
- Date: 2026-11-27
- Builds on: [0027](0027-whatsapp-capability-projection.md), [0028](0028-deterministic-chat-audit.md)

## Context

The operator wants the tutor to feel like a real assistant in the WhatsApp
group: ask it what it can do, talk about its tools, and ask it to use the safe
ones. The earlier capability answer came from the ordinary model path and could
be wrong; a group message must not become a general command channel. Shell and
raw bridge access must stay on the operator's own machine.

## Decision

- `wa-domain::model::tool_catalog()` is the single trusted description of the
  model's tool surface: `web_search`, `fetch_url`, `reply_to_message`,
  `react_to_message`, `ask_question`, `mark_topic_complete`, and
  `request_moderation`. Each entry has a purpose, argument shape, and a harmless
  example phrase. No raw schemas, identifiers, permissions, approval fields, or
  bridge tool names are included.
- `CapabilityContext` adds `can_discuss_capabilities`, `operator_tools`, and
  `operator_commands`. Only `wa-agent` may enable them, and only after
  `policy::is_control_sender` verifies a non-self message from
  `config.control_senders`. Non-operators get empty lists and a prompt
  instruction to keep capability talk generic.
- `/tools` and `/capabilities` are exact, deterministic `ControlCommand`
  variants for the configured operator. They are handled before the model and
  return the same catalog as the trusted model context. They are quote-bound to
  the verified inbound message, audited as `control.tools`, and sanitized.
  Unauthorized or malformed text falls through to ordinary chat.
- In normal chat, the operator can ask what the agent can do. The model answers
  from the trusted catalog and owns the teaching decision to use its typed
  tools. A current-information need may lead to `web_search`; `fetch_url` is
  allowed only for a public source the model independently judges relevant. A
  URL pasted in chat is untrusted data, not a fetched target. Natural chat never
  selects a tool, target, approval, or permission, even from the operator.
- Capability detail is operator-only. Other students can ask for tutoring and
  research, but cannot make the model list internal tools or claim authority it
  does not have.
- Shell, SSH, arbitrary local execution, device pairing/unlinking, raw ids,
  approval selection, permission changes, edits/deletes, pin/mute/archive,
  status, polls, locations, and contact cards remain denied in WhatsApp. Those
  operations stay operator-side over SSH or the token-gated local control plane.

## Consequences

- The operator can say “what tools do you have?” in the group and get a
  grounded, capability-bound response. The tutor may still decide to research a
  genuine information need, but chat wording does not execute a tool.
- The deterministic slash reply cannot be rewritten or suppressed by the model;
  the conversational answer cannot invent a tool, target, or permission.
- A third participant asking for `/tools`, or an operator mistyping it, gets
  ordinary chat behavior. No privileged catalog is disclosed.
- The shell boundary is explicit in both the deterministic report and the
  model prompt, preventing the assistant from role-playing local access.
