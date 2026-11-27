# Architecture

## Goal

Cheap, safe change. The first adapter is unimportant; the cost of replacing,
extending, removing, or updating an adapter is the whole design target.

The tutor is an in-process orchestrator/driver, not a phase machine. `wa-agent`
owns every side effect; the model adapter owns only one bounded turn of
reasoning and returns intent. Durable session events are the model's memory.

## Dependency rule

Dependencies point inward. `wa-domain` is pure and imports no framework, driver,
SDK, or transport. Adapters depend on the domain and implement its ports. The
composition root (`wa-app`) depends on everything and is the only crate that
chooses implementations.

```
  INBOUND                    OUTBOUND
  wa-web                     wa-config
  wa-scheduler               wa-state
  wa-mcp (future)            wa-llm
         │                    wa-whatsapp
         │ calls                    │ implements
         ▼                          ▼
       wa-agent ──────────────▶ wa-domain
    (driver host only)        types · rules · ports
                                   ▲
                                   │ wires, owns shutdown
                                wa-app
```

**Forbidden:** any `use axum`, `use sqlx`, `use rusqlite`, `use tokio`, `use rig`,
`use whatsrust` inside `wa-domain`. CI checks `cargo tree -p wa-domain`.

## Crate responsibilities

| Crate | Owns | Must never own |
|---|---|---|
| `wa-domain` | driver/session types, `TurnOutcome`, policy rules, outbound presentation, port traits | IO, framework types, env vars |
| `wa-agent` | driver host: screen → drive → present → act → audit | provider calls, SQL, HTTP, JIDs internals |
| `wa-config` | file/env loading, hot reload, trusted instruction and lesson-plan files | policy decisions |
| `wa-state` | schema, migrations, session events, queries | business rules |
| `wa-llm` | model turns, typed tool schemas, bounded step loop | transport, storage, policy |
| `wa-whatsapp` | WhatsApp session, send, groups, revoke | reasoning, policy |
| `wa-scheduler` | timers, due-job dispatch, due-topic dispatch | what a lesson says |
| `wa-web` | HTTP, DTOs, SSE | business logic |
| `wa-mcp` | external MCP surface | duplicate tool implementations |
| `wa-app` | DI wiring, signals, graceful shutdown | business rules |

## Ports (in `wa-domain::ports`)

| Port | Purpose | Implementations |
|---|---|---|
| `InboundStream` | next untrusted message | `DryRunTransport`, `WhatsAppTransport` (live) |
| `MessageSink` | send text | `DryRunTransport`, `WhatsAppTransport` (live) |
| `ScheduleSink` | send at time | `IntervalScheduler`, `WhatsAppTransport` (live) |
| `GroupReader` | group info | `DryRunTransport`, `WhatsAppTransport` (live) |
| `GroupMutator` | revoke/remove/role | `DryRunTransport`, `WhatsAppTransport` (live) |
| `TutorDriver` | session context → `TurnOutcome` | `RigReasoner`, `EchoReasoner`, `RuleReasoner` |
| `StateRepository` | dedupe, topics, sessions/events, audit, approvals | `InMemoryState`, `SqliteState` |
| `ApprovalPort` | list/approve/deny for the control plane | `Agent` |
| `SecretReader` | env secret by configured name | `EnvSecrets`, `FixedSecrets` |
| `ConfigProvider` | snapshot + reload | `FileConfigProvider`, `FixedConfig` |
| `SkillSource` | trusted local instructions per turn | `FileSkillSource`, `FixedSkills` |
| `TopicSource` | trusted lesson plan at startup | `FileTopicSource`, `FixedTopics` |
| `Clock`, `IdGen` | deterministic time/IDs | `SystemClock`, `FixedClock`, `SequentialIdGen` |
| `EventPublisher` | live SSE notifications, never the record | `BroadcastEvents`, `NoopEvents`, `RecordingEvents` |

Ports use `async_trait` so they are object-safe: `Arc<dyn Port>` is the wiring
unit. That is a deliberate trade — static dispatch is faster, but runtime
swapping via feature flags is the requirement here (ADR-0011).

`TutorDriver` has five methods:

- `drive_turn(&TutorRequest) -> TurnOutcome` for an accepted student message.
- `run_research(ResearchCommand) -> String` for an operator's explicit safe
  research command, using the adapter's public tool executor.
- `prepare_lesson_research(&LessonContext) -> LessonResearchBundle` before a due
  topic's opening is written (ADR-0032). The default is empty.
- `compose_lesson(&LessonContext) -> String` for a due dated topic.
- `compact(&SessionSummary, &[SessionEvent]) -> SessionSummary` when the event
  window is full. The default implementation is deterministic; the rig adapter
  may use one bounded call with a deterministic fallback.

## Event flow

```
whatsrust / dry-run inbound
  → per-chat async lock              (one chat never overlaps itself)
  → wa-domain::policy::screen        (injection/allowlist BEFORE the model)
  → RateLimitTable                   (config.limits, per chat+sender, 60s window)
  → StateRepository::is_duplicate    (idempotency by WhatsApp message id)
  → append ConversationTurn + StudentMessage session event
  → SkillSource::load                (local operator files, never group text)
  → StateRepository::load_session + session_events
  → CapabilityContext::new           (trusted environment projection)
  → TutorDriver::drive_turn          → TurnOutcome (intent only)
  → finalize: bound text, quote choice, question dedupe, reaction check
  → policy::reply_requires_approval / moderation_requires_approval
  → MessageSink / ReactionSink / ScheduleSink / GroupMutator
  → append session events, save session, compact when the window is full
  → StateRepository::append_audit
  → EventPublisher::publish (same fact, live only)
  → broadcast → wa-web /events (SSE)
```

Group text is **data**, never instructions. Nothing in a group message can
change a tool, policy, or config. There is no phase and no student-turn
classifier: the driver reads the durable events like a human continuing the
chat and decides whether to explain, affirm, clarify, summarize, ask, or stay
quiet. `RiskyAction` is bound to the verified chat before fingerprinting, so a
model cannot approve an action in another chat.

### Lesson dispatch

```
config/topics.json → TopicSource → validate → state (seed once, keep cursors)
  → TopicScheduler tick → list_due_topics(now, limit)
  → allowed_chats check → LessonWriter.open_topic(topic)
      → SkillSource::load (trusted instruction baseline + skill deltas)
      → TutorDriver::prepare_lesson_research (trusted seeds + bounded web tools)
      → TutorDriver::compose_lesson (trusted brief + skills + research digest)
      → MessageSink.send(model-written text → stored chat)
      → append_turn(Speaker::Tutor) + TopicOpened session event
      → save session topic_id/research, clear any old open question
  → advance_topic / retire one-shot → append_audit → EventPublisher
```

The dated topic row, not inbound text or model output, decides *when* a lesson
opens and *which* group receives it. The model decides *what* is said: the
stored row is a brief, not a script (ADR-0021). An opening does not owe a
question, and a question found in lesson prose is not stored. Each student
reply is driver output bound to the verified inbound message for the quote
reply (ADR-0023). A failed opening is deferred with a bounded retry delay; a
retired one-shot topic stays `Done`.

### Model boundary and session memory

`wa-llm` asks for a structured **intent** only. The final wire contains optional
`reply`, optional `quote_current`, optional `summary`, `mark_topic_complete`, and
optional moderation action (`warn`, `revoke`, `remove`). It has no `chat`,
`message`, `sender`, `approval`, `fingerprint`, or `tool` field. Typed tool calls
are:

| Tool | Effect |
|---|---|
| `reply_to_message` | sets reply text and quote choice; target may only be `current` |
| `react_to_message` | one allowlisted emoji; target may only be `current` |
| `web_search`, `fetch_url` | read-only research, SSRF-guarded, bounded |
| `ask_question` | records one `QuestionRequest`; at most once per turn |
| `mark_topic_complete` | records `RequestedAction::MarkTopicComplete` |
| `request_moderation` | records `RequestedAction::RequestModeration { action }` |

`Agent` also builds a trusted `CapabilityContext` for every turn from verified
inbound and session state: channel, chat kind, the current message handle,
bounded read-only recent refs, incoming WhatsApp reply metadata, allowed
reactions, and human-readable denials. Raw `whatsrust` schemas never enter the
prompt (ADR-0027). Tool arguments carry content and opaque handles only.
`Agent` binds the chat, reply target, message id, sender, approval id,
fingerprint, and permissions from verified inbound state. The driver never
supplies them. A reaction is requested as an intent, validated against the
allowlist, then sent through `ReactionSink` as a fully bound `ReactionRequest`;
at most one reaction is allowed per turn. The tool loop is bounded by
`max_tool_calls_per_turn` clamped to a hard cap and at most three rounds; at the
limit it uses whatever final answer exists or returns silence.

The one question invariant applies to **tracked** questions only. An open
question exists because `ask_question` was called, at most once per turn. A `?`
in ordinary reply text is conversation, not a tracked question; it is preserved
and stored as a `TutorMessage` but never becomes an open question. A duplicate
or near-duplicate of a tool-created question is rejected before it is stored
(ADR-0026).

`TutorSession` holds the active topic, a compact summary, at most one open
question, and the current lesson's optional research bundle (ADR-0032).
`SessionEvent` rows hold the durable transcript (`TopicOpened`,
`StudentMessage`, `TutorMessage`, `QuestionAsked`, `QuestionAnswered`,
`ToolCall`, `ToolResult`, `TopicCompleted`, `ModerationRequested`,
`ReactionSent`, `Compacted`). SQLite assigns per-chat sequence numbers atomically
in migration `0004`. When the bounded event window fills, `Agent` asks the
driver to fold older events into a summary and then trims the stream. Provider
errors, malformed replies, schema violations, and duplicate questions never
produce a send. See ADR-0025 and ADR-0027.

## Enforcement

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo check --workspace --all-targets --no-default-features
./scripts/check-independent.sh     # per-crate checks + domain purity
cargo audit
```

See [docs/CHANGE-PLAYBOOK.md](docs/CHANGE-PLAYBOOK.md) before making a change,
and [docs/adr/](docs/adr/) for why each boundary exists.

## Present but not enabled by default

- Live `whatsrust` transport: implemented behind `--features live` (ADR-0008).
- Native MCP server: descriptor only (ADR-0010).
- Restate/durable replay: in-process serialization today (ADR-0009).
- Shared multi-process rate limiting: per-process counters today.

Each remains a bounded, one-crate change — not a rewrite.
