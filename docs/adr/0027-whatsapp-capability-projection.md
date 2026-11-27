# 0027 — WhatsApp capability projection

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0025](0025-tutor-session-driver.md), [0026](0026-prose-questions-are-conversation.md)

## Context

The tutor now behaves like a person in a real WhatsApp group, but its sense of
the environment is incomplete. It already quote-replies to the exact verified
inbound message, but `wa-agent` does that binding silently; the model does not
see a capability catalog and cannot choose quote versus plain text. Incoming
messages that were themselves WhatsApp replies carry `reply_to` metadata in
`whatsrust`, but the live adapter dropped it. `whatsrust` also supports emoji
reactions, edits, revokes, status posts, polls, locations, and group
administration, while the agent has no reaction port at all.

OpenCode solves this class of problem with two layers: the model sees available
tools, and ordered permission rules bind what an action may touch. The naive
version here would be to paste the `whatsrust` MCP schemas into the prompt. That
would expose raw `jid`, message `id`, sender JIDs, `from_me`, and destructive
operations. Group text, a hallucinated id, or a prompt-injected tool argument
could then select a target. That is unacceptable.

The safe problem is not “give the model the bridge”. It is “give the model a
trusted projection of the bridge, then bind every action in the use case”.

## Decision

- `wa-agent` builds a `CapabilityContext` for every turn from verified state:
  channel, chat kind, the current message handle, a bounded read-only list of
  recent message refs, targetable handles, allowed reactions, and human-readable
  denials. The model receives this as trusted environment context.
- The only targetable handle is `current`. Recent refs are memory, not targets.
  The model never receives a raw chat, message, sender, approval, or fingerprint
  field in the wire or in tool arguments.
- The live adapter maps `whatsrust` reply metadata into an `IncomingReplyContext`
  carrying only `has_quoted_message` and bounded quoted text. Raw stanza ids and
  participant JIDs never cross into the domain prompt. Quoted text is still
  untrusted group content.
- `TurnOutcome` gains `quote_current` and `reactions`. At most one reaction may
  be requested per turn. `wa-agent` validates the target handle and emoji, then
  constructs a fully bound `ReactionRequest` from the verified inbound chat,
  message id, sender, and `from_me` flag.
- New typed driver tools:
  - `reply_to_message { text, quote?, target? }` — sets reply text and quote
    choice; `target` may only be `current`.
  - `react_to_message { emoji, target? }` — one allowlisted emoji; `target` may
    only be `current`.
- The reaction allowlist is a domain constant: `👍`, `🙂`, `❤️`, `🎉`, `🤔`, `👏`.
  Anything else fails at the tool boundary and never reaches the transport.
- A new `ReactionSink` port is implemented by both transports. Only
  `wa-whatsapp/src/live.rs` names `whatsrust`; it calls
  `WhatsAppBridge::send_reaction` with values supplied solely by `wa-agent`.
- Permission posture follows OpenCode's allow/deny/ask model without exposing
  raw bridge schemas:
  - allow: text reply, quote control, allowlisted reaction, research, tracked
    question, topic completion, moderation request
  - ask: revoke, remove, membership changes, scheduled sends outside the normal
    topic flow
  - deny: editing sent messages, raw identifiers, unlink/pairing, pin/mute/archive,
    status posts, polls, locations, and contact cards
- Reactions are audited as `reaction.sent` and recorded as a `ReactionSent`
  session event, so the model remembers that it reacted and the operator can see
  the fact without seeing a raw message id.

## Consequences

- The model can understand its environment — “I am in a WhatsApp group, I can
  quote or react, here is what the student quoted” — without holding bridge
  authority.
- A natural “🙂” can now be a real WhatsApp reaction instead of another chat
  message. The driver still decides whether silence, a reply, or a reaction is
  the human response.
- Quoting becomes a choice. The default remains quote-on-current, so existing
  behavior is preserved unless the driver explicitly sets `quote_current: false`.
- Group text still cannot choose a tool, a target, an emoji outside the
  allowlist, an approval, or a destination.
- Raw `whatsrust` capabilities remain available to the bridge/CLI for operator
  use; only the safe projection is exposed to the tutor driver.
