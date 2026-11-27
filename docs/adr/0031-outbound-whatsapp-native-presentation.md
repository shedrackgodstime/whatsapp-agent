# 0031 — Outbound WhatsApp-native presentation

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0025](0025-tutor-session-driver.md), [0030](0030-executable-operator-tool-commands.md)

## Context

The operator said the way the tutor replies matters, and asked what WhatsApp
"rich text" actually supports. Online research against WhatsApp's help centre,
Twilio's WhatsApp formatting reference, CM.com's text-message reference, and the
`whatsapp-rust` send API confirms the same boundary:

- WhatsApp renders formatting from literal marker characters in the message
  text. There is no outbound styling field in the protobuf send path used by
  this bridge; `send_text` sends plain text and a quote is attached separately
  as context.
- Supported markers are `*bold*`, `_italic_`, `~strikethrough~`, three backticks
  for monospace blocks, one backtick for inline code, and line-leading
  `- `, `* `, `1. `, or `> ` for lists and quotes.
- Markdown from a model or README does not render as intended. `**bold**`,
  `__bold__`, `~~strike~~`, `# Heading`, tables, and `[label](url)` arrive with
  their characters visible. Raw URLs auto-link; labelled Markdown links do not.
- Newer formatting is client-rendered and can vary by app version, so every
  message must still read correctly as plain text.

The model naturally writes Markdown. Without a presentation boundary, correct
reasoning still arrives looking like a pasted document, which breaks the
human-in-the-group requirement.

## Decision

- `wa-domain` gains a pure `presentation::whatsapp_text` function. It converts
  paired `**`/`__` to `*`, paired `~~` to `~`, triple emphasis to `*_text_*`,
  Markdown headings to bold lines, `[label](url)` and `![alt](url)` to
  `label: URL`, `+`/`•` bullets and `>quote` to their native forms, and fence
  language tags to plain triple backticks. It preserves code spans and fenced
  blocks verbatim, keeps single-line triple-backtick spans intact, collapses
  long blank runs, removes horizontal-rule-only lines, and leaves
  already-native WhatsApp markers alone. Presentation is idempotent.
- `wa-agent` applies that function through one `present()` helper at the send
  boundary. No outbound path can skip it: model turns, stored questions,
  `/audit`, `/tools`, `/reply`, `/search`, `/fetch`, `/ask`, `/complete`,
  `/moderate`, scheduled lessons, and approved message sends all pass through
  the same presentation and length bound.
- The trusted model prompt now requires WhatsApp-native syntax and explicitly
  forbids Markdown bold, double tildes, headings, tables, and labelled links.
  It also gives a small formatting discipline: bold only a short keyword or
  verdict, list only real steps or options, number only ordered steps, quote
  only quoted words, code only exact values, combine at most two markers, and
  keep every message readable as plain text. The lesson prompt carries the same
  rule. Presentation is a safety net, not a replacement for the prompt contract.
- Deterministic reports are authored with native markers (`*AUDIT*`,
  `*Capabilities*`, `*TOOLS*`, `*Operator commands*`) so operator commands look
  deliberate without depending on the model.
- Inbound group text is never rewritten by this module. It remains untrusted
  data. No message id, chat id, sender, approval selector, permission, or
  target is derived from formatted content.

## Consequences

- Replies render as WhatsApp text rather than pasted Markdown, while still
  degrading to readable plain text on clients that do not render a marker.
- The bridge and transport remain unchanged; no new protobuf field, media type,
  or rich-content API is introduced.
- Code examples and fetched text keep their literal markers inside code spans
  and fences, so presentation cannot corrupt a technical answer.
- The conversion is intentionally small and deterministic. It is not a full
  Markdown renderer; tables and complex nested markup remain out of scope and
  the prompt tells the model not to produce them.
- Tests cover conversion, code preservation, triple emphasis, copied list and
  quote forms, native-marker idempotence, deterministic report markers, the
  prompt discipline, and the agent send boundary. No test message is sent to
  the live group; real traffic is observed only.
