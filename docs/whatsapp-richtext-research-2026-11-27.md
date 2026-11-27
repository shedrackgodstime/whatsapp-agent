# WhatsApp response formatting research — 2026-11-27

The operator asked how the tutor's replies should look and what WhatsApp rich
text actually supports. This note records the online check behind ADR-0031.

## Sources checked

- [WhatsApp Help Center — How to format your messages](https://faq.whatsapp.com/539178204879377/?cms_platform=web&locale=en_US)
- [Twilio — Rich Messaging Features in the Twilio API for WhatsApp](https://www.twilio.com/docs/whatsapp/message-features)
- [CM.com — WhatsApp text messages and formatting](https://docs.cm.com/messaging/whatsapp/whatsapp-text-message)
- [The Verge — WhatsApp adds four new text formatting options](https://www.theverge.com/2024/2/21/24078957/whatsapp-text-formatting-shortcuts-bullet-lists-block-quote-highlight)
- [whatsapp-rust — Sending messages](https://whatsapp-rust.jlucaso.com/guides/sending-messages)
- [whatsapp-rust — MessageBuilderExt](https://docs.rs/whatsapp-rust/latest/whatsapp_rust/prelude/trait.MessageBuilderExt.html)

## What applies here

WhatsApp "rich text" is marker syntax inside the text body. The receiving
client renders the markers; the bridge sends a plain string. In the Rust
transport, `Client::send_text` builds an ordinary text message and
`Message::text_with_context` adds quote/mention context. There is no styling
field for us to set, so presentation must be decided before the send call.

| Intended rendering | Send this | Notes |
|---|---|---|
| Bold | `*text*` | Single asterisk. `**text**` is Markdown and shows extra stars. |
| Italic | `_text_` | Single underscore. |
| Strikethrough | `~text~` | Single tilde. `~~text~~` leaves extra tildes. |
| Monospace block | ` ```text``` ` | Three backticks; no language tag. |
| Inline code | `` `text` `` | One backtick each side. |
| Bullet list | `- item` or `* item` | Marker and space at line start. |
| Numbered list | `1. item` | Number, period, space at line start. |
| Quote line | `> item` | Angle bracket and space at line start. |
| Link | `label: https://...` | Raw URLs auto-link; `[label](url)` does not. |

Help-centre notes say newer formatting is client-rendered and was first
highlighted for Web/Mac desktop; the 2024 rollout brought lists, quotes, and
inline code to Android, iOS, Web, and Mac. Treat rendering as best-effort and
make every message readable when the markers are shown literally.

## Decision applied

ADR-0031 adds a pure outbound presentation boundary. Model text and
deterministic command reports are normalized to WhatsApp-native markers before
they reach `wa-agent`'s send call. Prompt instructions ask the model to write
that syntax directly; the converter catches common Markdown. Code spans and
fenced blocks are preserved exactly. No inbound text is rewritten, and no
message, chat, approval, or permission field is derived from formatted text.
