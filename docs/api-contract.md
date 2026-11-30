# Control Center API Contract

Base URL (default): `http://127.0.0.1:8080`  
Start server: `cargo run -- serve`

All errors return JSON:
```json
{ "error": "human-readable message" }
```
Status codes: `400 Bad Request` (validation), `404 Not Found`, `409 Conflict` (duplicate or channel not connected), `500 Internal Server Error`, `502 Bad Gateway` (upstream model failure). Tutorial message-send outcomes are returned in `delivery.status`.

---

## 1. Health & Status

| Method | Path | Description | Response |
| :--- | :--- | :--- | :--- |
| `GET` | `/health` | Liveness check | `{"status":"ok"}` |
| `GET` | `/api/v1/status` | Resource counts | `{"providers":1,"models":1,"skills":0,"topics":0,"rooms":1}` |

---

## 2. Accounts (Multi-WhatsApp Instances)

| Method | Path | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/accounts` | List all configured WhatsApp accounts with live `status` (`AccountView[]`) |
| `POST` / `PUT` | `/api/v1/accounts` | Create or update an account (`{"label":"JAMB Line 2","id":null,"channel_type":"whatsapp","session_db":null,"enabled":true}`; `id` and `session_db` are auto-generated uniquely if omitted) and hot-provision it |
| `DELETE` | `/api/v1/accounts/{id}` | Unlink, tear down, and delete an account (`204 No Content`) |

Once an account `id` is created (default: `"whatsapp"`), pass it as `{channel}` in all Section 3 endpoints and as `Room.channel`.

---

## 3. Channels (WhatsApp Lifecycle, Discovery & Config)

| Method | Path | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/channels` | List all channels and their connection status |
| `GET` | `/api/v1/channels/{channel}` | Get current status for one channel (e.g. `whatsapp`) |
| `GET` | `/api/v1/channels/{channel}/events` | **SSE** stream pushing live `status` events (`pairing_qr` / `pairing_code` → `connecting` → `connected` / `error`) |
| `POST` | `/api/v1/channels/{channel}/link` | Start linking via QR code (empty body) **or** phone pairing code (`{"phone_number":"2349127019076","custom_code":null}`), or resume saved session |
| `POST` | `/api/v1/channels/{channel}/unlink` | Logout and disconnect (`204 No Content`) |
| `GET` | `/api/v1/channels/{channel}/discover` | List all Groups (`@g.us`) and Channels (`@newsletter`) on the linked account |
| `POST` | `/api/v1/channels/{channel}/join` | Join a group (invite link/code) or channel (JID/invite) |
| `GET` | `/api/v1/channels/{channel}/config` | Get channel config, including auto-connect, debounce, and moderation settings |
| `PUT` | `/api/v1/channels/{channel}/config` | Update channel config; omitted moderation settings preserve their stored values |

**`ChannelStatus` variants:**
- `{"status":"disconnected"}`
- `{"status":"connecting"}`
- `{"status":"pairing_qr","qr_code":"..."}`
- `{"status":"pairing_code","code":"ABCD-1234"}`
- `{"status":"connected","account":"+234..."}`
- `{"status":"error","message":"..."}`

**`POST /api/v1/channels/{channel}/link` optional body (phone-number pairing):**
```json
{ "phone_number": "2349127019076", "custom_code": null }
```

**`PUT /api/v1/channels/{channel}/config` body:**
```json
{
  "enabled": true,
  "auto_connect": false,
  "debounce_ms": 1500,
  "moderation_mode": "delete",
  "moderation_delete_stickers": true,
  "moderation_delete_links": true
}
```

`moderation_mode` accepts `delete` (default), `log_only`, or `off`. New and
migrated configs default to deleting both supported message types from
non-admin senders. The `moderation_delete_*` fields select which message types
are considered; the legacy field names are retained for API compatibility.
In `log_only`, matching messages are logged and still reach the tutor. In
`delete`, the service attempts the channel's moderation-revoke operation and
withholds the message from the tutor even if deletion fails. These settings are
channel-wide. WhatsApp detects links in message text, matched URLs, and
supported captions. Set `moderation_mode` to `off` to explicitly disable
moderation.

`enabled: false` leaves the account linked for management, but disables inbound
processing, catch-up, scheduled tutorials, and immediate tutorial starts for
that channel. Re-enabling it resumes processing without requiring a relink.
`debounce_ms` must be between `0` and `60000` and updates apply to future
inbound message bursts immediately.

**`POST /api/v1/channels/{channel}/join` body:**
```json
{ "kind": "group", "target": "https://chat.whatsapp.com/INVITE_CODE" }
```

---

## 4. Providers & Models

| Method | Path | Body / Response |
| :--- | :--- | :--- |
| `GET` | `/api/v1/providers` | `Provider[]` (`api_key` masked as `"********"` when set) |
| `GET` | `/api/v1/providers/presets` | Built-in provider templates (`nvidia`, `openrouter`, `groq`, `cloudflare` as `"recommended"` free-tier providers, plus `openai`, `gemini`, `anthropic`, `deepseek`, `xai`, `ollama`) |
| `POST` | `/api/v1/providers/from-preset` | One-click setup: `{"preset_id":"openrouter","name":"OpenRouter Key 2","id":null,"api_key":"sk-or-...","account_id":null,"auto_seed_models":true}` (auto-generates unique `id` if omitted, auto-fills `base_url`/`kind`, and seeds recommended models; `cloudflare` requires `account_id`) |
| `PUT` | `/api/v1/providers` | `{"id":"nvidia","name":"NVIDIA NIM","kind":"openai","base_url":"https://integrate.api.nvidia.com/v1","api_key":"nvapi-...","enabled":true}` (sending `"********"` preserves the stored `api_key`) |
| `POST` | `/api/v1/providers/{id}/test` | Optional body `{"model_name":"..."}` → `{ "ok": true, "provider_id": "...", "model_name": "...", "latency_ms": 1200, "detail": "OK" }` |
| `DELETE` | `/api/v1/providers/{id}` | `204 No Content` |
| `GET` | `/api/v1/models` | `Model[]` |
| `PUT` | `/api/v1/models` | `{"id":"step5","provider_id":"nvidia","model_name":"stepfun-ai/step-5-preview","display_name":"Step 5","is_default":true,"enabled":true}` |
| `POST` | `/api/v1/models/{id}/default` | Enables `{id}` and sets it as the single default model |
| `DELETE` | `/api/v1/models/{id}` | `204 No Content` |

> Enabled models are tried in order (preferred/default model first, then remaining enabled models). Each model gets up to two attempts for timeouts and transient network/provider errors before moving to the next model; permanent HTTP errors such as invalid credentials are not retried. `Retry-After` guidance is honored up to 10 seconds. `LLM_TIMEOUT_SECS` caps the total fallback-chain duration; the default is 180 seconds when multiple models are enabled and 120 seconds for a single model.

**`GET /api/v1/providers/presets` item shape:**
```json
{
  "id": "cloudflare",
  "name": "Cloudflare Workers AI",
  "tier": "recommended",
  "kind": "openai",
  "base_url": "https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1",
  "requires_api_key": true,
  "requires_account_id": true,
  "free_tier_note": "Free daily Neurons quota on Workers AI",
  "recommended_models": ["@cf/meta/llama-3.3-70b-instruct-fp8-fast"]
}
```

**`POST /api/v1/providers/from-preset` response:**
```json
{
  "provider": { "id": "openrouter", "name": "OpenRouter", "kind": "openai", "base_url": "https://openrouter.ai/api/v1", "api_key": "********", "enabled": true },
  "models": [{ "id": "openrouter-meta-llama-llama-3-3-70b-instruct-free", "provider_id": "openrouter", "model_name": "meta-llama/llama-3.3-70b-instruct:free", "display_name": "...", "is_default": false, "enabled": true }]
}
```

---

## 5. Rooms (Groups & Channels — No DMs), Tutorials & Live Monitor

| Method | Path | Body / Response |
| :--- | :--- | :--- |
| `GET` | `/api/v1/rooms` | `Room[]` |
| `PUT` | `/api/v1/rooms` | `{"id":"jamb-sci","channel":"whatsapp","external_id":"120363...@g.us","kind":"group","name":"JAMB Sciences","subject_track":"sciences","interaction_mode":"interactive","model_id":null,"custom_instructions":null,"enabled":true}` |
| `DELETE` | `/api/v1/rooms/{id}` | `204 No Content` |
| `GET` | `/api/v1/rooms/{id}/messages?limit=50` | Recent persisted `RoomMessage[]` (limit `1..=200`, default `50`); stable sender IDs are stored internally and not returned |
| `GET` | `/api/v1/rooms/{id}/session` | Current `RoomSession` (`mode`: `"idle" \| "tutorial" \| "quiz" \| "paused"`, `active_topic_id`, optional `topic_selection`, `state_note`, `started_at_epoch_ms`) or `null` |
| `DELETE` | `/api/v1/rooms/{id}/session` | Reset room session back to `"idle"` (clears topic & notes) |
| `POST` | `/api/v1/rooms/{id}/tutorial/start` | Body: `{"topic_id":"JAMB Physics: Motion","model_id":null,"topic_selection":{"source":"catalog","exam_code":"JAMB","subject_slug":"physics","topic_slug":"motion","subtopic_slug":null}}` → generates and sends lesson immediately; `topic_selection` and `model_id` are optional for backward compatibility |
| `POST` | `/api/v1/rooms/{id}/tutorial/pause` | Pauses active tutorial (`mode: "paused"`) while preserving its topic, notes, and start time |
| `POST` | `/api/v1/rooms/{id}/tutorial/resume` | Resumes paused tutorial (`mode: "tutorial"`) with saved topic selection, notes, and participant history intact |

During an active tutorial, tutor context includes the session transcript from its
start and groups student contributions by stable sender identity. Sender IDs are
kept in local storage only; the model receives display names and participant
labels, not phone/JID identifiers. Legacy messages without sender IDs are grouped
by display name.

`topic_selection` in the session is optional for backward compatibility. When
present, it keeps follow-up tutor turns anchored to the active catalog or
saved/manual topic. Resetting the session clears it.

**`Room.interaction_mode` values:**
- `"interactive"` *(default)* — Bot replies to student messages and runs tutorials.
- `"broadcast_only"` — Pauses student chat replies; only manual/scheduled tutorials are sent.
- `"mentions_only"` — Bot only replies when mentioned or quote-replied.

**Tutorial start response:**
```json
{
  "decision": "reply",
  "chunks": ["..."],
  "delivery": {
    "status": "server_accepted",
    "messages": [
      {
        "decision_index": 0,
        "chunk_index": 0,
        "message_id": "MESSAGE_ID",
        "confirmation": "server_accepted"
      }
    ]
  }
}
```

`delivery.status` is `server_accepted`, `accepted_by_transport`,
`server_rejected`, `unconfirmed`, `failed`, `partially_accepted`, or
`not_sent`. Each item in `delivery.messages` includes its `message_id`,
`confirmation` (`server_accepted`, `server_rejected`, `accepted_by_transport`,
`unconfirmed`, or `failed`), `decision_index`, `chunk_index`, and optional
`detail`. `chunk_index` is zero-based within the corresponding decision's
chunks. A WhatsApp
`server_accepted` result means WhatsApp acknowledged
the outbound stanza; it does not prove that every group member received or read
the lesson. For WhatsApp, the API waits up to five seconds for each message's
server acknowledgement. A timeout is returned as `unconfirmed` rather than
retrying automatically. Send errors are also not retried automatically because
the transport may have sent the message before reporting an error; clients
should check the room before trying again.
The endpoint returns HTTP 200 when generation completed and the delivery result
is represented in the response; clients must inspect `delivery.status`.

Only chunks whose confirmation is `server_accepted` or
`accepted_by_transport` are added to room history. If a tutorial is partially
accepted, its session remains active and history contains only accepted chunks.
If no chunk is accepted, the room session is restored to its previous state.
Scheduled tutorials increment `runs_completed` only when every generated chunk
is accepted. An unsuccessful or partial scheduled attempt leaves the count
unchanged and defers the next attempt by the schedule interval. The schedule
list exposes the latest attempt's delivery result and a bounded attempt history.

---

## 6. Schedules

| Method | Path | Body / Response |
| :--- | :--- | :--- |
| `GET` | `/api/v1/schedules` | `Schedule[]` (`includes max_runs`, `runs_completed`, `model_id`, and last delivery attempt status) |
| `PUT` | `/api/v1/schedules` | Create or update a schedule. `topic_ref` remains the generation-compatible display reference; optional `topic_selection` stores stable identifiers and is used when generating scheduled lessons. |
| `DELETE` | `/api/v1/schedules/{id}` | `204 No Content` |

- **One-time tutorial**: set `"max_runs": 1` (auto-disables after firing once).
- **N-times tutorial**: set `"max_runs": N` (auto-disables after `runs_completed >= N`).
- **Pause schedule**: `PUT /api/v1/schedules` with `"enabled": false`.

For catalog selections, send:

```json
{
  "topic_selection": {
    "source": "catalog",
    "exam_code": "JAMB",
    "subject_slug": "physics",
    "topic_slug": "motion",
    "subtopic_slug": "equations-of-motion"
  }
}
```

For saved/manual topics, use
`{"topic_selection":{"source":"saved","topic_id":"saved-topic-id"}}`.
`topic_selection` is optional for existing clients and legacy schedules; when
omitted on update, the existing value is retained. The human-readable
`topic_ref` remains in place for tutorial generation and backwards
compatibility.

Each schedule also returns `last_attempt_epoch_ms`, `last_delivery_status`,
`last_delivery_detail`, and `attempt_history`. The latest fields are `null`
and the history is empty until its first due attempt. History entries contain
`attempted_at_epoch_ms`, `delivery_status`, and `delivery_detail`. The service
retains the most recent 50 actual attempts.

Statuses are `server_accepted`, `accepted_by_transport`, `server_rejected`,
`unconfirmed`, `failed`, `partially_accepted`, `not_sent`, or
`generation_failed`. Editing the schedule preserves these server-managed
fields. Connection-not-ready deferrals are not attempts and do not update the
history.

---

## 7. Agent Rules, Skills & Topics

| Method | Path | Body / Response |
| :--- | :--- | :--- |
| `GET` | `/api/v1/agent-config` | `{"persona_instructions":"...","reply_footer":"...","max_actions_per_turn":3}` |
| `PUT` | `/api/v1/agent-config` | Same shape as above |
| `GET` | `/api/v1/skills` | `Skill[]` |
| `PUT` | `/api/v1/skills` | `{"id":"...","name":"...","description":"...","instructions":"...","enabled":true}` |
| `DELETE` | `/api/v1/skills/{id}` | `204 No Content` |
| `GET` | `/api/v1/topics` | `Topic[]` (optional manual topics; MCP syllabus works without these) |
| `PUT` | `/api/v1/topics` | `{"id":"...","name":"...","subject":"...","description":"...","syllabus_notes":"...","enabled":true}` |
| `DELETE` | `/api/v1/topics/{id}` | `204 No Content` |

---

## 8. MCP Servers & Cached Resources

| Method | Path | Body / Response |
| :--- | :--- | :--- |
| `GET` | `/api/v1/mcp` | `McpServerConfig[]` |
| `PUT` | `/api/v1/mcp` | `{"id":"jambmax","name":"JambMax","transport":"http","url":"https://api.jambmax.com/mcp","api_key_env":"CONTENT_API_KEY","api_key_header":"X-API-Key","command":null,"args":[],"enabled":true}` |
| `DELETE` | `/api/v1/mcp/{id}` | `204 No Content` |
| `GET` | `/api/v1/mcp/{id}/resources` | Cached `McpResourceInfo[]` |
| `GET` | `/api/v1/mcp/{id}/read?uri=...` | Cached JSON content of the MCP resource |

---

## 9. Catalog (Exams, Subjects & Syllabus Topics — Cached)

Requires `CONTENT_API_BASE_URL` (and `CONTENT_API_KEY` for subjects/syllabus) in `.env`. Responses are cached for 15 minutes.

| Method | Path | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/catalog/exams` | List all available exams (`JAMB`, `WAEC`, `NECO`, etc.) with subject summaries |
| `GET` | `/api/v1/catalog/exams/{exam}/subjects` | List all subjects for an exam (e.g. `/api/v1/catalog/exams/JAMB/subjects`) |
| `GET` | `/api/v1/catalog/syllabus/{exam}/{subject}` | List syllabus topics & examinable objectives (e.g. `/api/v1/catalog/syllabus/JAMB/physics`) |

---

## 10. Dev Test Simulators *(Testing Only)*

| Method | Path | Body |
| :--- | :--- | :--- |
| `POST` | `/api/v1/agent/simulate` | `{"room_id":"jamb-sci","sender":"Ada","message":"..."}` |
| `POST` | `/api/v1/agent/simulate-batch` | `SimulateRequest[]` |
