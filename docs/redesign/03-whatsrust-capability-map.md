# 03 — whatsrust capability map

This is the ground truth for what the transport already provides. It is based on
the pinned wa-rs fork in `/home/kristency/Projects/whatsrust/Cargo.toml` and the
code present on 2026-11-27. Line numbers are a snapshot; struct and variant names
are the contract.

## 1. The raw event world

wa-rs emits a large event enum, including message, receipt, chat presence,
presence, connection/pairing, group/app-state, sync, stream error, and raw
notification events. The bridge installs one callback and matches events in
`whatsrust/src/bridge.rs`.

The canonical message object delivered by whatsrust is `WhatsAppInbound`:

```rust
pub struct WhatsAppInbound {
    pub sequence: u64,
    pub bridge_id: String,
    pub jid: String,
    pub id: String,
    pub content: InboundContent,
    pub sender: String,
    pub sender_raw: String,
    pub push_name: String,
    pub timestamp: i64,
    pub reply_to: Option<ReplyContext>,
    pub is_from_me: bool,
    pub is_group: bool,
    pub mentions: Vec<String>,
    pub ephemeral_expiration: Option<u32>,
    pub flags: MessageFlags,
}
```

`whatsrust/src/bridge.rs:582-616`

`InboundContent` variants:

- `Text { body, link_preview }`
- `Image { data, mime, caption, width, height }`
- `Audio { data, mime, seconds, is_voice }`
- `Video { data, mime, caption, seconds, width, height, is_gif }`
- `Document { data, mime, filename, caption, page_count }`
- `Sticker { data, mime, is_animated, sticker_emoji }`
- `Location { lat, lon, name, address, url, is_live }`
- `Contact { display_name, vcard, additional_contacts }`
- `ReactionAdded { target_id, emoji, target_sender }`
- `ReactionRemoved { target_id, target_sender }`
- `Edit { target_id, new_text, mentions }`
- `Revoke { target_id }`
- `PollCreated { question, options, selectable_count }`
- `PollVote { poll_id, selected_options }`
- `DeliveryReceipt { message_ids, status, chat_jid, sender }`

`whatsrust/src/bridge.rs:304-419`

Supporting types:

- `MessageFlags { is_forwarded, forwarding_score, is_view_once }`
- `InboundLinkPreview { url, title, description }`
- `ReplyContext { stanza_id, participant, quoted_text }`
- `PresenceEvent::{Composing, Recording, Paused, Online, Offline}`
- `MessageRef { chat_jid, message_id, from_me, sender_jid }`

## 2. Reply and quote path

Inbound:

1. `unwrap_to_inner()` unwraps ephemeral/view-once wrappers.
2. `extract_reply_to()` searches `context_info` on extended text, image, video,
   audio, document, and sticker messages.
3. It requires `ctx.stanza_id`.
4. It copies `stanza_id`, `participant`, and `quoted_text`.
5. `quoted_text` comes from `quoted_message.conversation`, extended text, or
   image/video/document captions.

`whatsrust/src/bridge.rs:3202-3282`

Raw message cache:

- `BoundedMsgCache`, capacity 256.
- inserted on inbound message.
- used by forward and reply quote header.
- `get()` does not refresh recency.
- `whatsrust/src/bridge.rs:788-825`, `:2717-2721`, `:1927-2000`

Outbound reply:

- `ReplyPayload { text, reply_to_id, reply_to_sender, mentions, has_quoted_message }`
- `send_reply_mentioned()` flushes read receipts, loads cached raw proto, stores it
  as `payload_blob`, and enqueues `OutboundOpKind::Reply`.
- Worker decodes `payload_blob` into `quoted_message` and sets `contextInfo`.
- Group replies require full sender JID.

`whatsrust/src/outbound.rs:136-148`, `:397-432`;
`whatsrust/src/bridge.rs:1951-2000`;
`whatsrust/src/api.rs:644-669`

Important: `/api/history` and `/api/search` return a flat `InboundRow` with no
reply context, mentions, flags, raw sender, or structured media. The rich object
is on the in-process event path: the bridge callback delivers it through the
`mpsc` channel consumed by `wa-whatsapp`, and `WhatsAppBridge::subscribe_events()`
exposes `BridgeEvent` in the same process. SSE (`/api/events`) is the stock
daemon's projection of that event bus, not something this embedded agent already
consumes. History/search must never be treated as canonical perception.

## 3. Identity handling

- `resolve_sender()` returns a phone-number user for PN JIDs; for `@lid` it tries
  `sender_alt`, then the `lid_pn_mapping` table, then the raw user part.
- `resolve_chat_jid()` only normalizes `@lid` DM chats.
- `resolve_alternate_chat_jid()` maps between LID and PN.
- `MessageRef::from_inbound()` sets `sender_jid` for group or incoming DM; from-me
  DM has none.
- Group reactions require full participant JID.
- Group replies require full sender JID.
- `status@broadcast`, broadcast, and newsletter JIDs are filtered out; `@lid` is
  not.

`whatsrust/src/bridge.rs:3936-4025`, `:679-705`, `:4339-4347`;
`whatsrust/src/api.rs:656-660`, `:706-719`

Design rule: normalized identity classes and opaque handles may exist in
`TutorObservation`; raw jids, stanza ids, and participant ids stay in the
transport/binder-only store. Raw identity never enters `TutorRequest`,
`WorkingSet`, tool arguments, prompts, or outward text. The binder alone resolves
an opaque ref to the full participant JID required for group quote/reaction
binding. See [08 §1](08-type-and-policy-schemas.md).

## 4. Outbound operations

`OutboundOpKind` has 21 variants:

```text
text, reply, image, video, audio, document, sticker, location, contact,
reaction, unreact, edit, revoke, poll, forward,
view_once_image, view_once_video,
status_text, status_image, status_video, status_revoke
```

`whatsrust/src/outbound.rs:12-34`

Queue schema: `id`, `jid`, `payload`, `op_kind`, `payload_json`, `payload_blob`,
`wa_message_id`, `delivery_status`, `last_error`, `status`, `retries`,
`retry_after`, timestamps.

Queue semantics:

- atomic claim
- mark sent with WhatsApp id
- mark failed with exponential backoff capped at 64 seconds
- requeue stale inflight
- prune completed/failed rows
- `enqueue_and_wait()` subscribes to event bus before enqueueing and waits 30 s

Worker behavior:

- does not claim while disconnected
- pacing before client acquisition
- auto composing for text/reply/forward
- auto recording for voice notes
- writes WhatsApp id after successful send
- emits `Sending`, `Sent`, `Failed`
- intermediate failures are stored but not emitted as terminal `Failed`

`whatsrust/src/storage.rs:167-182`, `:332-538`;
`whatsrust/src/bridge.rs:1310-1394`, `:4031-4232`

## 5. Receipts, presence, and lifecycle

Receipt mapping:

- `Delivered` → `Delivered`
- `Read | ReadSelf` → `Read`
- `Played | PlayedSelf` → `Played`
- `Sender` → `Sent`
- `ServerError` → `Failed`
- others → `Unknown`

Receipt-driven status events use `job_id: 0`; correlate on `wa_message_id`.
Synthetic inbound receipts are created from receipts.

`whatsrust/src/bridge.rs:2914-3021`

Presence:

- `start_typing`, `start_recording`, `stop_typing`, `stop_recording`
- HTTP routes for chat state
- incoming `Composing`/`Paused` → `PresenceEvent`
- `PresenceEvent` is emitted through an optional `presence_tx` channel; it is **not**
  part of `BridgeEvent`/SSE. The stock daemon and the current embedded
  `wa-whatsapp` adapter leave `presence_tx` unset, so presence is structurally
  available but not currently surfaced.
- Before presence is a redesign gate, the embedded adapter must create the
  channel, set `BridgeConfig::presence_tx`, and map it into typed observations
  with adapter-assigned ordering/correlation. Otherwise presence remains
  optional and deferred, not live.

`whatsrust/src/bridge.rs:1224-1260`, `:1695-1707`, `:3048-3080`

## 6. HTTP, SSE, and MCP

Read-only HTTP: `/health`, `/api/status`, `/api/qr`, `/api/groups`,
`/api/group-info`, `/api/history`, `/api/search`, `/api/group-invite-link`,
`/api/events` (SSE).

Mutating HTTP: sends, reply/edit/react/unreact/revoke, media, location, contact,
forward, poll, chat-state, group mutations, chat mutations, status/story mutations.

SSE carries full `BridgeEvent` frames with inbound sequence and outbound status.
It is richer than history/search, but the embedded agent's canonical perception
source is the same event bus in-process: the `WhatsAppInbound` mpsc channel and/or
`subscribe_events()`. If we ever enable the HTTP API on the embedded bridge for
SSE, it must be the same bridge and session, never a second linked device.

MCP exposes 30 tools but is a lossy projection of HTTP:

- no forward, QR, SSE/events, unreact, media variants, group create/add/remove/leave
- chat mutations such as pin/unpin, mute/unmute, archive/unarchive, mark read,
  delete, and star/unstar **are** exposed, so do not describe MCP as having no
  chat-state mutations
- schemas disagree with HTTP for send/location/contact
- do not treat MCP as the canonical agent surface unless it is fixed

## 7. Caches and state

- inbound dedup cache: `(bridge_id, message id)`, generation-tracked
- raw message cache: 256 entries, used for reply/forward
- group metadata cache: TTL 5 minutes, invalidated by group events/mutations
- state watch channel
- QR watch channel
- event bus capacity 2048
- poll keys persisted
- read receipt batching with 200 ms coalescing

## 8. What we currently throw away or flatten

- wa-rs `MessageInfo` fields: `server_id`, wire type, category, multicast,
  media type, edit metadata, bot info, meta info, verified name, device meta.
- `MessageSource` fields: addressing mode, recipient alt, broadcast list owner,
  recipient.
- media bytes are `#[serde(skip)]` in serialized JSON.
- history stores media as display strings like `[image 12KB] caption`.
- reply context reduced to three strings; quoted message type/proto not retained.
- encrypted reactions skipped.
- poll voter identity used for decryption but not exposed.
- receipts flattened to status; synthetic receipt job id is 0.
- presence can be dropped and is not configured in the stock daemon.
- calls are not surfaced by the pinned wa-rs event enum.
- app-state/group/contact/pin/mute/archive/star/read/disappearing events are logs
  or cache invalidations, not agent-visible events.
- outbound retry nuance hidden from status/SSE.
- documentation drift: `ARCHITECTURE.md` says 17 outbound ops and 256 event bus;
  code has 21 and 2048.

## 9. Design implications

1. Consume the in-process event path, not flattened history; SSE is a projection
   of that same bus, not a second source.
2. Preserve `sequence` as ordering truth.
3. Keep raw identity in the binder-only store; hide it from the model.
4. Treat queue job id and WhatsApp message id as different correlation keys.
5. Expose outbound status as observation, not conversational input.
6. Wire `presence_tx` before treating presence as live; otherwise defer it as
   optional structured context, not prompt flavor.
7. Add typed app-state events only when the tutor needs them; do not add raw
   notification dumps to prompts.
8. Fix MCP gaps if MCP becomes an agent surface; otherwise use the Rust API/event
   bus directly.
9. Add request-level idempotency if we ever accept actions from external callers.
10. Respect history retention: 24h outbound, 30d inbound. Important facts must be
    durable in our own typed event log, not in whatsrust history.
