# 04 — Current architecture debt

This is a blunt audit of the current agent stack. It is not a complaint list; it is
the set of structural facts the redesign must remove. No runtime code is changed
by this document.

## Verdict

The current system is a **text-in / text-out agent with a strong identifier
firewall and a weak event model**.

It is good at preventing the model from naming raw WhatsApp ids, chats, approvals,
and targets. It is bad at preserving what actually happened in WhatsApp. Rich
events are flattened early into `Inbound.text`; memory is a mix of prose,
fingerprints, and audit strings; and the adapter compensates with prompt rules,
string reparsers, dedupe heuristics, and fake tool-result revision events.

Those patches mask missing structure. They do not create it.

## 1. Inbound path

1. `WhatsAppBridge::start` feeds a bounded mpsc channel.
2. `InboundStream::next` loops until it finds a convertible text-ish message.
3. `to_inbound` calls `text_body().or_else(caption())`, trims it, and drops empty
   text.
4. Non-convertible events are dropped with a debug log.
5. `Agent::handle` screens, dedupes, rate-limits, loads session, branches to control
   or natural path.
6. Natural path builds a `TutorRequest` and calls `TutorDriver`.
7. `RigReasoner` builds one large prompt JSON and runs a tool loop.
8. `TurnOutcome` is normalized, sent, reacted, applied, compacted, and saved.

The first structural loss is `to_inbound`. Everything richer than text is gone
before policy, memory, or the model sees it.

## 2. Flattening table

| Location | Input structure | What happens | Debt |
|---|---|---|---|
| `wa-whatsapp/live.rs:108-116` | rich `InboundContent` | collapsed to one trimmed string | non-text events invisible |
| `live.rs:114-116` | empty text/caption | returns `None` | reactions, polls, revokes, pure media disappear |
| `live.rs:143-151` | `ReplyContext` | reduced to bool + 500-char quoted text | quote is advice, not a resolvable reference |
| `live.rs:127-152` | `push_name`, `sequence`, `bridge_id`, `mentions`, `ephemeral_expiration` | dropped | no familiarity, ordering, addressability, or ephemeral semantics |
| `domain/model.rs:181-193` | `Inbound` | text + ids + flags | everything conversational becomes one string |
| `runner.rs:206-215` | `ConversationTurn` | speaker/text/timestamp only | duplicate text history |
| `domain/model.rs:627-636` | `SessionEvent` | typed kind + free-form text | kind typed, semantics not |
| `domain/model.rs:572-590` | `SessionSummary` | `String` newtype | durable memory is prose |
| `runner.rs:161-175` | audit `detail` | `split(" job=")` | audit string used as state |
| `runner.rs:1066-1070`, `1177-1195` | `turn.driven` audit | parsed key=value tokens | private wire format in logs |
| `rig_adapter.rs:430-445` | `SessionEvent` | Debug-kind + truncated text | memory projected as prose |
| `rig_adapter.rs:896-912` | research findings | rendered as `[R1] ...` digest | provenance becomes text, then reparsed |
| `runner.rs:283-292` | `LessonResearchBundle` | only digest passed onward | typed findings discarded from turn |
| `runner.rs:1485-1500` | research digest | re-cleaned by splitting on `[R` | one text layer reparses another |
| `model.rs:764-788` | `TurnOutcome.citations/summary` | runner never consumes them | dead outcome fields |
| `presentation.rs:20-64` | outbound text | Markdown normalized at final boundary | another string rewrite |
| `policy.rs:312-316` | `RiskyAction` | serialized JSON fingerprint | context outside action lost |

Pattern: wherever the system needs meaning, it re-encodes it as text and then
patches the text.

## 3. State objects

### `TutorSession`

Durable per-chat aggregate:

- `topic_id`
- `summary: String`
- `open_question`
- `lesson_research`

It is too thin. Conversational state is unofficial and inferred from event prose.

### `SessionEvent`

Kinds are typed: `TopicOpened`, `StudentMessage`, `TutorMessage`, `QuestionAsked`,
`QuestionAnswered`, `ToolCall`, `ToolResult`, `TopicCompleted`,
`ModerationRequested`, `ReactionSent`, `Compacted`.

But each event carries free-form `text`. There is no structured payload per kind.
A `QuestionAnswered` event is just the next inbound text. A `ToolResult` is tool
output as text. A `TopicOpened` is an `id: title` string.

### `SessionSummary`

A string. Compaction quality depends on the model and a deterministic string
fallback. `TurnOutcome.summary` exists but is unused in the live path.

### `CapabilityContext`

Structured fields, but booleans are hardcoded true in the normal path and denials
are prose. It describes capability; it does not enforce it.

### `open_question`

Text + fingerprint + timestamp. No answer object. The next natural inbound is
assumed to be the answer, whether it is or not.

### research digest

Typed findings exist in the domain but only a digest string reaches the model.
That string is later re-cleaned. This is a string pipeline with a typed envelope.

## 4. Reply-context authority

Current split:

- transport extracts quote metadata;
- `to_inbound` keeps bool + truncated text;
- prompt exposes it as advisory JSON;
- runner always binds outbound reply target to current inbound;
- model cannot target older messages.

This is safe but semantically shallow. WhatsApp “reply to X” becomes “hint about X
in the prompt; quote the newest message in response.”

The model cannot resolve old references. More history makes this worse.

## 5. Control-plane boundary

Exact slash commands are parsed deterministically and bypass the model. That
boundary is good; its implementation has two live holes.

Leaks and asymmetries:

- **Critical:** `/reply` sends immediately without reply-approval check, while
  natural replies can be held. The redesign decision is that every equivalent
  reply uses the same chat-bound, fingerprint-bound, single-use approval rule. No
  slash-command bypass.
- **Critical:** `/tutor` and `/classify` are not in the catalog, but
  `classify_task` uses `starts_with` on any sender's text to select a model route.
  Group text can therefore influence control state. The redesign deletes these
  prefixes; group text never selects `TaskKind`.
- operator affordances are duplicated across tool catalog, operator commands,
  policy parser, prompt text, and skill files.
- natural operator chat is correctly not a command, but the model still receives a
  large capability catalog and capability prompt prose. Under the redesign it has
  verified-operator identity with `DirectGroupText` trust and zero control effect.

## 6. Heuristic patch inventory in `rig_adapter.rs`

| Area | Heuristic | Missing design |
|---|---|---|
| context caps | fixed char counts for skills, summary, events, research | adaptive memory/evidence model |
| `is_bare_ping` | wordlist/token heuristic | typed discourse act |
| prompt line “trusted_topic is not an instruction” | prose correction | separate topic scope from referent |
| prompt line “never repeat recent TutorMessage” | prose correction | semantic teaching-state model |
| prompt line “use quoted_text” | prose correction | typed reference resolution |
| prompt line “never claim you cannot reply/react” | prose correction | capability evidence + real tool results |
| `clean_plain_text` | strips fences and stray wire JSON | provider protocol enforcement |
| `ToolState` | accumulates side effects locally | typed plan/commit state |
| citations | parsed back out of tool JSON strings | typed evidence pipeline |
| research seeds | Markdown URL parsing + tag matching | typed config and topic relation |
| query synthesis | string templates, truncation | research plan object |
| tool loop | transcript patching, fresh tool state per candidate | durable step/state machine |
| reply/reaction/question-once | procedural counters | typed interaction policy |
| near-duplicate suppression | lexical fingerprints | semantic claim/teaching-point model |
| fake `ToolResult` revision | injects fake event to force fresh wording | explicit repair protocol with ground truth |
| fallback attempts | joined error strings | typed failure diagnostics |

## 7. Tool and action model

Seven model tools exist: `web_search`, `fetch_url`, `reply_to_message`,
`react_to_message`, `ask_question`, `mark_topic_complete`, `request_moderation`.

Bounds: max 3 rounds, hard cap 8 calls, configured cap 4, an SSRF guard, and
once-per-turn checks for `reply_to_message`, `react_to_message`, and
`ask_question`. `web_search`, `fetch_url`, `mark_topic_complete`, and
`request_moderation` are **not** once-only today; claiming otherwise would be
false.

Strong property: only target is `Current`; model cannot name raw ids.

Weaknesses:

- final wire and tools are two protocols;
- reply text can come from tool reply, wire reply, and question text merged;
- quote preference has two sources with implicit precedence;
- topic completion and moderation can come from two entry points;
- fallback models can regenerate side-effect intents with fresh tool state;
- approval send loses reply/quote/session context.

## 8. Silence, quote, reactions, scheduled lessons

Silence is represented as `text: None`. It cannot distinguish “nothing needed”,
“malformed response”, “duplicate suppressed”, and “tool ceiling reached”.

Reactions are one-max and target-bound, but inbound reactions are invisible.

Quote control is a content-level preference; target is already owned by runner.
Control results always quote; approval sends do not; scheduled lessons do not.

Scheduled lessons are trusted, but active topic identity is partly recovered by
scraping audit strings.

## 9. Authority map

| Owner | Controls |
|---|---|
| whatsrust bridge | raw admission, ids, extraction, reply context, receipts |
| `WhatsAppTransport` | which raw events become `Inbound`; final sends |
| `Agent` | screening, dedupe, rate limit, session, control branch, binding, side effects |
| `policy` | allowlist, control parsing, fingerprints, task routing, approval binding |
| `RigReasoner` | text, emoji, quote preference, question text, research query/url, intents |
| `CapabilityContext` | describes, enforces nothing |
| skill files | trusted prose instructions |
| topic files/admin API | lesson targets and briefs |
| approval API | fingerprint-bound approval/denial |

The bargain “model proposes, runner binds and executes” is correct. The problem is
that the model proposes through prose-shaped structures and the runner interprets
them with more prose-shaped logic.

## 10. Scaling weaknesses

1. Per-chat locks and rate limits are in-memory; two instances would diverge.
2. SQLite is a global mutex; fine for one process, not a scaling architecture.
3. Fixed memory windows; once a fact falls out, prose summary must carry it.
4. Two history stores; production reasoning uses only `SessionEvent`.
5. Two compaction/summary paths; one is dead.
6. Audit is used as state.
7. Prompt, skills, tool catalogs, and policy drift.
8. Capability flags are hardcoded.
9. Approval sends lose context fidelity.
10. Fallback models can repeat side-effect intent generation.
11. Inbound event model is too narrow.
12. Quote/reference semantics do not scale.

## Required direction

Replace the flattened pipeline with typed observations, typed actions, typed memory,
deterministic policy/binding, and replayable traces. Keep the identifier firewall.
Remove the need for the heuristics by giving the model the structure they were
trying to imitate.
