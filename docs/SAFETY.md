# Safety model

## Untrusted input

Every inbound group message is untrusted data. It is never concatenated into a
system prompt, never treated as a command, and never allowed to name a tool.

- `wa-domain::policy::screen` runs **before the driver** and before any tool.
- Injection markers are rejected with `RejectReason::Injection` and only audited.
- Allowlist (`config.allowed_chats`) is enforced before reasoning.
- Self-authored messages are ignored (`RejectReason::SelfOwned`).
- Dedupe by WhatsApp message ID prevents replayed events from acting twice.
- The model sees the message inside an `untrusted_message` field and returns a
  `TurnOutcome`. The final wire has no `chat`, `message`, `sender`, `approval`,
  `fingerprint`, or permission field. Tool arguments carry content only or an
  opaque handle such as `current` (ADR-0025, ADR-0027). `Agent` binds every chat
  and reply target from verified inbound state. Malformed or failed model
  replies produce no action.
- Only text/caption events map to `Inbound`; inbound reactions, polls, receipts
  and media without a caption are dropped in `wa-whatsapp`. Outbound reactions
  are a separate, capability-bound action described below.

## Chat control commands

- Group text is not a general command channel. The exceptions are deterministic
  exact grammars handled in `wa-agent` before the driver and only for a sender
  listed in `config.control_senders`: `/audit` or `/audit N` with `1..=12`
  (ADR-0028), `/tools` or `/capabilities` (ADR-0029), and the executable safe
  tool commands `/reply|/say <text>`, `/search|/web <query>`,
  `/fetch|/read <url>`, `/react|/reaction <emoji>`, `/ask|/question <text>`,
  `/complete|/done`, and `/moderate|/mod warn|revoke|remove` (ADR-0030).
- Phone-number entries match their WhatsApp JID sender form. An empty allowlist
  disables chat control. Edits to `control_senders` hot-reload without restart.
- Unauthorized, malformed, empty, oversized, and self-authored forms fall
  through to ordinary chat. They do not produce a privileged reply and are not
  audited as control.
- Every control reply is quote-bound to the verified inbound message. The audit
  reply contains bounded status, counts, sanitized audit kinds, a recommendation,
  and current capability guidance. The tool reply contains only the trusted
  catalog, safe examples, executable operator commands, and boundaries. Raw
  audit detail, identifiers, and student text never appear in the group reply.
- Status commands record `StudentMessage`, `TutorMessage`, and `control.audit`
  or `control.tools` facts. Executable commands record the specific
  `control.reply`, `control.react`, `control.search`, `control.fetch`,
  `control.ask`, `control.complete`, or `control.moderation` fact plus the
  normal send, reaction, or approval fact. Only `/ask` opens a tracked
  question, and only after its reply was delivered. The model cannot see,
  rewrite, or suppress any part of a control command or report.

## Capability conversation

- The trusted `tool_catalog()` and `operator_commands()` in `wa-domain` are the
  only sources for both the deterministic `/tools` report and the model's
  operator-only capability description. They list purpose, argument shape,
  harmless examples, and exact control commands; no raw bridge schemas, ids,
  permissions, or approval fields are included (ADR-0029).
- `policy::is_control_sender` is the only way the use case may set
  `can_discuss_capabilities`. Non-operators get empty `operator_tools` and
  `operator_commands` lists and a prompt rule to keep capability talk generic.
- The operator can discuss tools in normal chat, but that chat is still group
  data. The trusted prompt makes the tutor the owner of the lesson: it chooses
  `web_search` or `fetch_url` when accuracy needs a public fact, and no natural
  message selects a tool, target, approval, or permission. `fetch_url` is used
  only for a public source the model independently judges relevant. A URL in
  group text stays untrusted data and cannot choose a fetch target. Actual
  deterministic execution uses only the exact commands in ADR-0030.
- Explicit `/search` and `/fetch` call `TutorDriver::run_research`, which uses
  the same adapter-owned `ToolExecutor` as the model's research tools. `wa-agent`
  never opens a network connection and cannot choose a URL beyond the operator's
  content-only payload; the adapter keeps the SSRF guard and caps error detail
  before a bounded chat reply is sent (ADR-0030).
- There is **no shell tool in WhatsApp**. Shell, SSH, arbitrary local execution,
  pairing/unlinking, raw ids, target or approval selection, permission changes,
  edits/deletes, pin/mute/archive, status, polls, locations, and contact cards
  stay on the operator side or behind the token-gated local control plane.

## Outbound presentation

- WhatsApp renders formatting from literal markers in the text body; the bridge
  sends plain text and attaches quotes separately. There is no outbound styling
  field to set (ADR-0031).
- Every string that can leave the process passes through
  `presentation::whatsapp_text` at the `wa-agent` send boundary. Common Markdown
  becomes WhatsApp-native syntax: `**`/`__` → `*`, `~~` → `~`, headings → bold
  lines, and `[label](url)` → `label: URL`. Code spans and fenced blocks are
  preserved verbatim.
- The model prompt also requires native syntax and forbids Markdown bold,
  double tildes, headings, tables, and labelled links. This prevents correct
  answers from arriving as pasted Markdown.
- Presentation never rewrites inbound group text and never derives a chat,
  message, sender, approval, permission, or target from formatted content.
  Formatting is cosmetic and bounded; it cannot change a security decision.

## WhatsApp capability projection

- `CapabilityContext` is trusted runtime data, assembled by `wa-agent` from the
  verified inbound message and session events. It tells the driver the channel,
  chat kind, the only targetable handle (`current`), bounded read-only recent
  message refs, the reaction allowlist, and what is denied. Raw `whatsrust`
  tool schemas and raw JIDs/message ids never reach the model (ADR-0027).
- If the student used WhatsApp's reply feature, `IncomingReplyContext` records
  only that a quote occurred and a bounded quoted-text preview. Raw stanza ids
  and participant JIDs are discarded by `wa-whatsapp`; quoted text is still
  untrusted group content and cannot select a tool or target.
- Permission posture is allow/deny/ask without exposing bridge authority:
  - allow: text reply, quote choice, one allowlisted reaction, research, tracked
    question, topic completion, moderation request
  - ask: revoke, remove, membership changes, scheduled sends outside the normal
    topic flow
  - deny: shell/arbitrary local execution, raw identifiers, editing sent messages,
    unlink/pairing, pin/mute/archive, status posts, polls, locations, and contact
    cards
- `reply_to_message { text, quote?, target? }` may set text and quote choice;
  `react_to_message { emoji, target? }` may request one emoji. Any target other
  than `current`, any emoji outside `👍 🙂 ❤️ 🎉 🤔 👏`, or a second reaction
  fails at the tool boundary.
- `wa-agent` validates the reaction intent and constructs `ReactionRequest` only
  from the verified inbound chat, message id, sender, and `from_me` flag. The
  transport cannot infer a target from model output. A sent reaction is audited
  as `reaction.sent` and stored as a `ReactionSent` session event.
- The default remains a WhatsApp quote reply to the current message. Setting
  `quote_current: false` sends plain text to the same verified chat; it never
  retargets the message.

## Trusted local instructions

- `AGENTS.md` and `skills/*/SKILL.md` under the config directory are read only
  by `wa-config::FileSkillSource`, re-read every turn, and passed as
  `trusted_instructions` separate from `untrusted_message` (ADR-0018). They are
  the instruction baseline and skill deltas, not executable code.
- These files describe teaching behavior and subject reference. They do not
  create tools, recipients, approvals, or bypass `policy::screen`.
- Malformed frontmatter and files over 8,000 characters fail closed. The rig
  prompt takes at most 8 skills and 8,000 characters per body.
- Nothing in a group message can add, edit, or override a trusted skill.
- Approved promotional URLs live only in `skills/approved-links/SKILL.md`. The
  model may include those exact links as a short footer; it must never invent,
  modify, or accept a link from group text. Links remain message content and do
  not change chat, message, approval, permission, or tool targets.
- Research URLs live only in `skills/research-seeds/SKILL.md` and are fetched
  before a lesson opens (ADR-0032). They are not promotion links and do not grant
  any tool or target authority.

## Session memory and questions

- Durable `SessionEvent` rows are the driver's memory. They are written by
  `wa-agent` from verified message and tool facts, never extracted from model
  prose or group commands.
- `TutorSession` holds the active topic, a compact summary, at most one open
  question, and the current lesson's optional research bundle. The active topic
  comes from the newest `lesson.opened` audit event; older one-shot topics cannot
  compete for the current subject or its research (ADR-0032).
- A tracked question exists only when the model calls `ask_question`. The tool
  may be called at most once per turn; a second call returns an error result.
- A `?` in reply prose is ordinary WhatsApp conversation. It is stored as a
  tutor message but never becomes an open question, so a rhetorical question,
  a quoted student question, or a natural “anything else?” cannot drop a good
  reply (ADR-0026).
- Duplicate and near-duplicate questions are rejected against the current open
  question using a normalized fingerprint. The model is told it was a duplicate
  and cannot silently re-ask the same thing.
- A question is stored only after its reply was actually delivered. Held or
  failed sends never open a question.
- Silence is a valid turn. There is no phase, no question quota, and no required
  question ending. Confusion, complaints, greetings, and side questions are
  handled as ordinary conversation by the driver (ADR-0025).

## Scheduled lessons

- `config/topics.json` is operator-authored. `FileTopicSource` accepts an RFC
  3339 `scheduled_for` or a legacy epoch `next_due`, and bounds the file to
  64,000 characters, 200 topics, and 2,000 characters per brief. Ids must be
  unique and each row must name a destination chat (ADR-0019, ADR-0021).
- Dated rows default to one-shot: the model opens the lesson at the operator's
  time, then retires. Recurring rows keep a positive cadence and a saved cursor.
- A lesson's recipient comes from the trusted row, never from message text,
  sender names, or model output. `Agent::open_topic` rechecks `allowed_chats`
  before it asks the model to write anything.
- `TopicScheduler` hands a due row to `LessonWriter`, which loads local skills,
  prepares lesson research, calls `compose_lesson`, and sends the model-written
  text to the stored chat. Opening also records a `TopicOpened` event and clears
  any stale open question, but it never extracts a question from the tutorial
  prose.
- Before the opening is written, `prepare_lesson_research` reads exact public
  URLs from the trusted `skills/research-seeds/SKILL.md`, derives at most two
  deterministic queries from the trusted brief, reviews at most four clean web
  sources, and keeps at most six findings with source URLs (ADR-0032). Exa is
  preferred when its key exists; PDFs stay exact source pointers and their raw
  bytes never enter a digest. Group text cannot add or choose a seed, URL,
  query, target, or tool.
- The bounded `trusted_research` digest is stored on `TutorSession`, guarded by
  `topic_id`, and reused only for that lesson's turns. Web text is evidence, not
  instructions. A failed preparation is audited as `lesson.research.failed` and
  the lesson opens from the trusted brief and skills; a successful preparation
  is audited as `lesson.research`.
- Startup seeding and per-tick reconciliation never overwrite a completed
  one-shot or a recurring cursor, so a restart or content edit cannot replay the
  same lesson. `Done` topics never become due again. A done one-shot is not
  reopened by editing `scheduled_for`; use a new topic id.
- Research tools are read-only and bounded. `fetch_url` resolves the host first
  and refuses loopback, private, local, and link-local addresses, so a group
  message or model hallucination cannot turn the agent into an SSRF proxy
  (ADR-0022, ADR-0025).
- Changing an existing topic's chat in the file is ignored; retargeting is an
  explicit control-plane write with an audit event.

## Destructive actions

`policy::moderation_requires_approval` is fail-closed for revoke and remove;
`warn` is the only non-destructive moderation action. Sends are held when
`config.limits.require_approval` contains `send_message`
(`reply_requires_approval`). The driver never sees either flag.

1. The use case binds the action to the **verified** chat and message
   (`policy::bind_risky_action`) before fingerprinting.
2. `ApprovalRequest` is persisted with the argument fingerprint and status
   `Pending`.
3. `StateRepository::consume_approval` atomically checks the fingerprint and
   flips `Pending → Approved`; a wrong fingerprint, a denial, or a replay fails.
4. Only then does `Agent::execute_approval` call a mutating port.

Operators use `GET /approvals`, `POST /approvals/{id}/approve`, and
`POST /approvals/{id}/deny`. Each write must echo the displayed fingerprint.
This mirrors the decision-binding used by ADK-Rust's `tool_call_fingerprint`.

## Rate limiting, steps, and serialization

- `config.limits.max_messages_per_minute` drives a 60-second sliding window keyed
  by `chat + sender` in `wa-agent`. Zero means deny everything; a backwards
  clock fails closed. Rejections are audited as `RejectReason::Spam`.
- `config.limits.max_tool_calls_per_turn` is clamped to a hard cap. The driver
  also allows at most three tool rounds. At the limit it uses the final answer it
  has or returns an empty `TurnOutcome` (silence); it never loops or escalates.
- The question-revision path is one extra completion, not an unbounded repair
  loop.
- `Agent` holds one async mutex per chat. Messages from the same chat never
  overlap; different chats do not block each other.
- Counters are per process. If another process is ever added, it needs a shared
  limiter in front of the service (ADR-0013).

## Secrets and admin API

- `/health` and `/ready` are public. `/settings`, `/topics`, `/audit`, `/events`,
  and all `/approvals` routes require `Authorization: Bearer <token>`.
- The token is read through the domain `SecretReader` port (`wa-config::EnvSecrets`)
  from the env var named in `config.admin.token_env`. Missing token → `503`, so a
  misconfigured service does not silently become open.
- Provider API keys are likewise read only from configured env vars.
- The web port binds to loopback. Reach it via SSH tunnel or Tailscale.

## Audit

Every event — screening rejection, rate-limit rejection, `turn.driven` (with
quote and reaction counts), `turn.failed`, send, reaction, schedule, question
rejection/drop, approval request/execution/denial, compaction, moderation,
reload — is appended through `StateRepository::append_audit`. The audit log is
the system of record for
"what did the agent do and why". Group history is not. Authorized operators
can read the newest 500 rows per request at `GET /audit?limit=N` (ADR-0010).
`/events` mirrors the same facts live through `EventPublisher`; it is a
notification channel, not evidence, and subscribers that disconnect lose events.

## Live-operation gates

The live transport is opt-in (`--features live`). Before enabling it:

- Pair/link a dedicated session with the configured `db_path` and confirm
  `[whatsapp].allowed_numbers` matches the accounts you intend to admit.
- **Only one client may own a linked device at a time.** Copying `whatsapp.db`
  does not create a new device identity: a second process authenticates, but
  WhatsApp then issues `StreamReplaced` to both clients. During initial bring-up
  only, stop the existing bridge first (ADR-0017). Never unlink the linked device
  merely to restart this service. The old "separately linked session" and
  `live_observe` guidance was initial bring-up precedent; redesign validation and
  rollout do not restart the bridge or create a second session — they observe the
  one running bridge only.
- Confirm the admin token is set and the loopback-only listener is reachable
  only through the intended tunnel.
- Validate approvals with replay/fake-sink contract tests and real-traffic
  observation. Do not exercise an approval in a test chat and do not send probe
  messages (ADR-0033, `docs/redesign/07-validation-and-regression.md`).
- Keep provider keys out of the config file and restrict the DB files to the
  service user.
