# Changelog

All notable changes are documented here. Format: Keep a Changelog; versioning:
Semantic Versioning. Pre-1.0 minor releases may contain breaking changes and must
say so explicitly.

## [Unreleased]

### Added
- ADR-0044 implementation: live inbound events carry transport-verified chat,
  stanza id and sender in `RawContext`, while `TutorObservation` stays opaque.
  Synthetic local context is now limited to presence, outbound status and other
  non-inbound surfaces, so allowlist, dedupe, evidence and operator checks use
  the real trusted identity.
- ADR-0043 implementation: inbound trace correlation is process-generation
  scoped, so a restarted bridge can reuse its raw sequence numbers without the
  durable store rejecting observations as duplicate traces. Full correlation-key
  uniqueness is enforced in SQLite and the in-memory fake; sequence lookup
  returns the newest stored trace.
- ADR-0042 implementation: the live transport pre-binds exact `allowed_chats`
  entries at start, so scheduled lessons resolve their generation-scoped chat
  refs immediately after a restart instead of deferring until an inbound message
  arrives. Unconfigured chats are never pre-bound.
- Phase 8 contract completion: every non-regression checkbox in
  `docs/redesign/07-validation-and-regression.md` is now checked, and this entry
  is the acceptance pointer required by the migration plan. Final gates passed:
  fmt, `git diff --check`, clippy `-D warnings`, all-features tests, no-default
  check, `scripts/check-independent.sh`, typed parity 18/18, and `cargo audit`
  with only `chrono`/`fxhash` unmaintained warnings. No test messages, bridge
  restart, unlink, or second session occurred; the 08:14 WAT capability answer is
  unchanged.
- ADR-0041 implementation: one authority route with an ordered `model` plus
  `fallback`, `default_model` safety fallback, no task selection, and no `[R1]`
  stripping.
- ADR-0040 implementation: approvals carry `capability_version` and their
  concrete bound action; the domain recomputes the expected fingerprint and
  rejects tampered or legacy approvals closed.
- Clean typed cutover under ADR-0036: one authoritative typed path, no legacy
  fallback, config schema v5 with one `tutor_enabled` kill switch, and the
  parity gate passing before legacy deletion.
- Dependency security fix: `rusqlite` moved to `0.41` in this workspace and the
  path-linked `whatsrust` transport, pulling `libsqlite3-sys 0.39.1`; SQLite
  sequence parameters are converted explicitly to `i64`.
- ADR-0039 carries binder-owned typed evidence with each `ObservedEvent`, so
  exact operator command payloads reach the authority step without raw text,
  a wider content schema, or a model-resolved evidence ref.
- ADR-0038 binds moderation approvals to the current turn's opaque message or
  actor ref, and carries that target in the bound state mutation. No raw identity
  enters the approval or model-facing action.
- ADR-0037 defines typed state and approval persistence: one
  `TypedStateRepository`, migration 0006, fingerprint-bound approvals carrying
  their concrete bound action, deterministic topic refs, and append-only trace
  attempts. This records the schema and trust boundary before the runtime cutover.
- ADR-0036 amends the redesign cutover: Phases 2–7 become one replacement-first
  clean-cutover track, the final codebase has one typed path, config schema v5
  replaces `[redesign]` flags with a single `tutor_enabled` kill switch, and
  legacy deletion happens only after the parity gate. Contract §14, migration
  plan, validation runbook, and ADR index now agree; no runtime behavior changed
  in this commit.
- Phase 1 typed observation foundation, with no live behavior change:
  `wa-domain` now owns opaque refs, trust labels, capability/control/discourse
  types, typed observations and trace headers; `wa-whatsapp` maps the real
  whatsrust inbound, presence, and outbound-status surfaces into those types
  with a binder-only raw-identity store; `wa-state` adds migration 0005 and an
  append-only `ObservationStore` implemented by SQLite and the in-memory fake;
  `wa-contracts` enforces one shared store contract; and `wa-agent` exposes a
  config-gated `ObservationCapture`. Redacted fixtures replay the recorded
  msg 112/113 and 359/422 referent sequences plus reactions, edits, revokes,
  receipts, media, presence, and bare pings. See ADR-0035.
- ADR-0034 clarifies kill-switch dependency: `shadow` is side-effect-free and may
  run ahead, `active` requires all earlier phases `active`, and rollback cascades
  every later phase to `legacy`. It resolves a contradiction between contract
  §14 and the Phase 7 rollout order before implementation.
- Written observation-action redesign contract in `docs/redesign/` (including
  normative type/trust/policy schemas) and ADR-0033. It defines typed perception
  from whatsrust, typed memory, one authority-led tutor action union,
  deterministic validation/binding, explicit silence, exact control grammar, and
  a replayable trace per inbound sequence. SAFETY.md and the change playbook were
  aligned to the observe-only, no-test-message rules. This is documentation only;
  no runtime behavior changed in this commit. See `docs/redesign/README.md`.
- Workspace skeleton with strict inward-only dependency rule.
- `wa-domain`: newtypes, driver/session types, pure policy functions, ports, std-only fakes.
- `wa-contracts`: shared conformance suite for adapters.
- `wa-agent`: driver host with screen → drive → act → audit and approval gate.
- `wa-config`: figment file/env provider with `notify` hot reload.
- `wa-state`: SQLite adapter with numbered migrations + in-memory reference.
- `wa-llm`: offline echo and rule drivers behind `TutorDriver`.
- `wa-llm`: real `RigReasoner` on `rig-core` 0.47.1 with a bounded model/tool step
  loop, typed tools, a small final intent wire, provider-qualified routing, and
  fail-closed fallback handling.
- NVIDIA Nemotron 3.5 Bolt E4B provider and routes: `nvidia:nvidia/nemotron-3.5-bolt-e4b`
  drives Reply/Tutor with Groq/OpenAI fallbacks; `NVIDIA_API_KEY_FILE` is the
  preferred credential source.
- `wa-whatsapp`: dry-run transport implementing all transport ports.
- `wa-whatsapp`: opt-in `live` adapter wrapping `whatsrust::bridge::WhatsAppBridge`;
  text/caption-only inbound mapping, durable sends/schedules, groups, and revoke.
- `wa-app`: opt-in `live` feature, bridge start/stop on the shutdown path.
- `wa-config`: `EnvSecrets` implements the domain `SecretReader` port and
  resolves `<NAME>_FILE` first, failing closed when the file is unreadable.
- `deploy/`: ready-to-copy systemd unit and provider variable-name example.
- Local `.env` support: gitignored `.env` plus tracked `.env.example`, resolved
  through `SecretReader` with process variables taking precedence.
- `wa-app`: `provider_smoke` example for one bounded driver turn with no WhatsApp
  transport.
- `wa-app`: `live_observe` example for observe-only live transport validation.
  It pairs a fresh session and logs inbound text, with no agent, sink, scheduler,
  approval, or send path. Validated with group and direct messages; no sends.
- `wa-app`: hot-swappable tutor driver. Config reloads rebuild provider routes
  and swap the driver behind a stable handle, no restart required. Local `.env`
  edits are re-read on reload; process variables still require a restart.
- `wa-domain`/`wa-config`/`wa-agent`: trusted `SkillSource` loads `AGENTS.md` and
  `skills/*/SKILL.md` into `TutorRequest.skills` on every turn; no config schema
  change and no new watcher.
- `wa-llm`: local skills are sent as bounded `trusted_instructions`, separate
  from `untrusted_message`.
- `wa-domain`/`wa-agent`/`wa-scheduler`/`wa-app`: `EventPublisher` port and
  broadcast adapter. Turn outcomes, sends, rejections, approvals, reloads, and
  topic dispatch/block/failure now appear on `/events` as well as in `/audit`.
- `wa-web`: bearer-token middleware on every route except `/health` and `/ready`;
  fingerprint-bound `/approvals` list/approve/deny endpoints; bounded newest-first
  `/audit?limit=N` reads.
- `wa-domain`/`wa-state`: `StateRepository::list_audit` with the same conformance
  check on the in-memory and SQLite adapters.
- `wa-agent`: per-chat serialization, `config.limits` rate limits, and atomic
  fingerprint-bound approval execution. Rate-limit keys are bounded and expired
  keys are reclaimed so untrusted senders cannot grow memory without limit.
  Failed approval execution is audited so a consumed-but-unexecuted action is
  visible to operators.
- `wa-scheduler`: interval `ScheduleSink` driver.
- Topic-driven lesson dispatch: `TopicStatus`, due-topic reads, cursor advance,
  `TopicSource`, `FileTopicSource`, and `TopicScheduler` with allowlist checks
  and post-send cursor advancement (ADR-0019).
- `wa-app`: seeds `config/topics.json` at startup and reconciles trusted lesson
  content on every tick without resetting saved cursors; the topic dispatch loop
  runs alongside inbound and config loops.
- `wa-web`: real `GET /topics` (all groups, bounded, or filtered by `chat`) and
  validated `POST /topics` writes with audit events.
- `wa-web`: axum health/ready/settings/topics/audit/SSE endpoints.
- `wa-mcp`: descriptor-only placeholder.
- `wa-app`: composition root, graceful shutdown, dry-run end-to-end wiring.
- Config schema v2: typed OpenAI-compatible providers, env-var-only credentials,
  task-aware provider-qualified model routes.
- Config schema v3: `[whatsapp]` bridge settings (session DB, bridge id, pairing,
  allowed numbers, pacing, reconnect/drain timing).
- `wa-app`: rig driver wired by default with explicit offline fallback; rig can
  be disabled with `--no-default-features`.
- Dated lesson briefs: `topics.json` accepts RFC 3339 `scheduled_for`; dated rows
  default to one-shot and hand a trusted brief to the model instead of sending a
  stored script (ADR-0021).
- `LessonWriter` port and `Agent` implementation: allowlist, chat lock, local
  skills, model-written lesson send, tutor-turn recording, and
  `lesson.opened`/`lesson.blocked` audits.
- `TutorDriver::compose_lesson` and a bounded `web_search`/`fetch_url` loop in
  `wa-llm`, with Tavily/Exa secrets via `SecretReader`, keyless fallback, and an
  SSRF guard (ADR-0022, ADR-0025).
- Durable `ConversationTurn` history and `SendRequest.reply_to`: every student
  reply is quote-bound to the verified inbound message; tutor turns are recorded
  so the driver can avoid repeating itself (ADR-0023).
- `TutorSession` + `SessionEvent` stream: durable topic, compact summary, at most
  one open question, and the current lesson's optional research bundle per
  group. SQLite migration `0004_tutor_sessions.sql` assigns per-chat sequence
  numbers atomically (ADR-0025).
- Typed tools `ask_question`, `mark_topic_complete`, and `request_moderation`.
  Only `ask_question` can open a question; the other two record intent-only
  actions that `wa-agent` binds to the verified chat and message.
- Compact session memory: the driver folds older events into a `SessionSummary`
  and the use case trims the event stream when its bounded window fills.
- Human-like operator instructions: `AGENTS.md`, `jamb-tutor`, and
  `lesson-driver` were rewritten to teach naturally, allow silence, and remove
  forced question endings and quiz cadence.
- ADR-0025 plus updated architecture/safety/README/runbook text for the driver
  design. ADR-0024 is retained as a superseded historical record.
- ADR-0026: prose question marks are conversation; only `ask_question` creates a
  tracked question. Driver failures are audited as `turn.failed`.
- Trusted `CapabilityContext`: the driver sees its WhatsApp environment, the
  current opaque target handle, bounded read-only recent refs, incoming reply
  metadata, allowed reactions, and denials instead of raw bridge schemas
  (ADR-0027).
- Typed tools `reply_to_message` and `react_to_message`: quote choice and a
  single allowlisted emoji reaction; both accept only `target: "current"`.
- `ReactionSink` port and live `whatsrust` reaction adapter; reactions are bound
  by `wa-agent`, audited as `reaction.sent`, and stored as `ReactionSent` events.
- Deterministic chat `/audit`: sender-bound by hot-reloadable
  `config.control_senders`, exact `/audit` or bounded `/audit N` grammar, and a
  quote-bound sanitized report with status, metrics, recommendations, and
  capability guidance (ADR-0028). Unauthorized or malformed forms fall through
  to ordinary chat.
- Operator capability conversation: trusted `tool_catalog()` shared by the
  deterministic `/tools` and `/capabilities` commands and the model's
  `CapabilityContext`; natural operator questions get grounded answers about
  actual tools, while non-operators get generic capability talk. Natural
  research may use `web_search`/`fetch_url`; there is no shell tool in WhatsApp
  (ADR-0029).
- Executable operator tool commands: sender-bound `/reply`, `/search`, `/fetch`,
  `/react`, `/ask`, `/complete`, and `/moderate` run the real safe tools before
  the model, with content-only payloads, current-message target binding, bounded
  research through `TutorDriver::run_research`, approval-only revoke and remove,
  and specific `control.*` audit facts. Natural chat does not execute tools
  (ADR-0030).
- Outbound WhatsApp-native presentation: a pure converter normalizes model and
  deterministic Markdown to WhatsApp markers before every send, preserves code,
  and works with a prompt rule that asks the model to write native syntax
  directly. Research note: `docs/whatsapp-richtext-research-2026-11-27.md`
  (ADR-0031).
- Tightened WhatsApp formatting discipline in both prompts and expanded the pure
  converter for triple emphasis, `+`/`•` bullets, `>quote`, heading closing
  hashes, single-line triple-backtick spans, and idempotence. Formatting is now
  explicitly limited to short keywords, real steps or options, ordered numbers,
  quoted words, and exact values (ADR-0031).
- RUNBOOK now shows how to add an operator style skill from SSH examples, and
  the trusted instructions no longer conflict with WhatsApp-native formatting.
- Added a provisional `lesson-opening-style` skill from the operator's first
  lesson-start sample: numbered sections, short definition, short why list, and
  one JAMB trap. The forward/share demands and reaction pressure were excluded.
- Added an `approved-links` skill with the exact WhatsApp, Telegram, quiz, and
  assistance URLs the operator wants promoted. Promotion is one short footer
  after the teaching; the model cannot invent or accept links from group text.
- Pre-opening lesson research: a trusted `research-seeds` skill supplies exact
  public URLs that the driver reviews before the opening is written. The bounded
  digest is stored on the session, guarded by `topic_id`, injected into the
  lesson and same-topic turn prompts, and audited as `lesson.research` or
  `lesson.research.failed` (ADR-0032). Research is evidence, not instructions,
  and is never sourced from group text.

### Changed
- WhatsApp group quote replies and reactions now send the full participant JID
  at the transport boundary. The model still sees only the compact verified
  sender, and outbound quotes still target only the current inbound message.
- Bare WhatsApp presence pings such as `?` and `Hey?` are no longer swallowed by
  repeated-text suppression, but they also cannot replay an old recap: a
  repeated draft gets one explicit fresh-line revision, then silence. Compaction
  no longer records a greeting as the student's last answer.
- Incoming WhatsApp reply context is now used as a pointer to the quoted point:
  the tutor answers it and never claims it cannot reply or react. Raw stanza ids
  and participant JIDs stay hidden; outbound quotes target only the current
  message (ADR-0023, ADR-0027).
- Ordinary chat, including the operator's, stays group data: the tutor owns the
  lesson and chooses its own tools. Only exact slash commands execute before the
  model (ADR-0029, ADR-0030).
- systemd unit hardens the service with `PrivateDevices`, `ProtectHome`, and a
  restrictive umask while keeping config readable and `var/` writable.
- Live transport validation requires linked-device exclusivity: a copied session
  DB authenticates but still conflicts with the original bridge at WhatsApp
  level (ADR-0017).
- `Settings::schema_version` is now 3; config files using schema 1 or 2 are rejected.
- `RiskyAction` variants carry their verified chat; approvals are bound to that
  chat and consumed exactly once. Approvals written by older builds cannot be
  executed (fail closed).
- `wa-web` handlers behind auth now require `Authorization: Bearer <token>`.
- Lesson wording and every question are now model-written from the topic brief,
  trusted local skills, and the session event stream; the scripted
  `question-bank` skill was removed.
- `config/config.toml` restricts `allowed_chats` to the single test group and
  leaves `require_approval` for destructive actions only; `auto_mark_read` is off
  so group text stays data (ADR-0021).
- The model boundary is now a small final wire plus typed tools rather than a
  multi-variant `Decision`. Tool args and the final wire cannot name a chat,
  message, approval, fingerprint, or permission (ADR-0025).
- `wa-app` wraps `TutorDriver` in `HotDriver` and delegates `drive_turn`,
  `prepare_lesson_research`, `compose_lesson`, and `compact` across hot reloads.
- The reply quote bubble is selected by driver intent: default quote-on-current
  is preserved, but `quote_current: false` sends a plain message to the same
  verified chat (ADR-0027).

### Removed
- Natural-language operator tool intent and search-confirmation parsing. Debug
  phrases such as “ask me the question” and “go on” are never control-plane
  grammar.
- `LessonState`, `LessonPhase`, `StudentTurn`, `DecisionContext`, `Decision`,
  `Reasoner::decide`, `classify_student_turn`, `trusted_next_question`, and
  `last_question()` are gone. Old `lesson_state` rows are ignored rather than
  patched; `0003` stays in migration history.
- No phase prompts, no answer→question loop, and no keyword classifier for
  confusion or pacing feedback. Human-like judgments belong to the driver.

### Fixed
- Exhausted provider fallbacks now report every attempt, including the real
  primary failure, instead of only the final unconfigured candidate.
- Inbound loop shutdown no longer waits on a blocked `InboundStream::next`;
  cancellation and backoff are raced against the shutdown token.
- `/ready` now validates the active config and pings `StateRepository`, returning
  `503` on a broken schema or unavailable database instead of always reporting
  ready. `/health` remains process liveness only.
- NVIDIA model id is `nvidia/nemotron-3.5-bolt-e4b` on the public gateway; the
  `stg/` prefix used by the Build playground returns 404 on direct calls.
- rig 0.47 defaults its OpenAI dialect to `/responses`; all OpenAI-compatible
  providers now pin `Route::Chat`, which NVIDIA and other gateways actually serve.
- Provider keys now resolve through the domain `SecretReader` port instead of
  direct environment reads in `wa-llm`, so file-backed provider secrets work and
  no adapter outside `wa-config` touches the process environment.
- Slash-containing model names survive provider-qualified routing; only the
  first colon is treated as the provider separator.
- Runtime IDs are process-scoped (boot time + PID), so an audit or approval row
  written after a restart cannot overwrite an earlier row with the same ID.
- Config hot reload only reacts to the configured file, not sibling files such as
  backups or logs in the same directory.
- Stable Rust builds: `whatsrust` no longer enables the nightly-only `simd`
  feature of the low-level `whatsapp-rust` crates (ADR-0016).
- Config hot reload no longer loops on its own file reads: only create/modify/
  remove events for the exact config file count, no-op settings are ignored, and
  one shared watch receiver observes each change once (ADR-0020).
- `wa-app` sets a 32 MiB Tokio worker stack in the composition root. The live
  bridge's deep async chain no longer needs an external `RUST_MIN_STACK` (ADR-0020).
- The hot-reload `HotDriver` wrapper delegates `compose_lesson` and `compact` as
  well as `drive_turn`. Previously a wrapper that inherited trait defaults sent
  the topic brief verbatim or produced a naive summary.
- Lesson-writing instructions share one user message with the trusted brief;
  a separate array-form system turn was applied inconsistently by the NVIDIA
  chat gateway.
- A `?` in reply prose no longer drops the turn. Only `ask_question` creates a
  tracked question; rhetorical and quoted questions stay ordinary conversation
  (ADR-0026). Any real driver failure is now audited as `turn.failed`.
- Moderation and send approvals are decided after the turn outcome by the use
  case, using `moderation_requires_approval` and `reply_requires_approval`; the
  model cannot request an approval id or bypass either check.
- Inbound `whatsrust` reply metadata is no longer dropped: the driver can see
  that the student quoted a message without receiving the raw stanza id or
  participant JID (ADR-0027).
