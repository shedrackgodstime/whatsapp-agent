# Architecture

This document describes the typed observation/action agent that is implemented
today. ADR-0033 and later ADRs describe this typed design; ADR-0024 and ADR-0025
are history where they conflict.

## Invariants

1. Every inbound surface becomes one immutable `TutorObservation` inside an
   `ObservedEvent`. Raw chat/message/actor identities stay in `RawContext` for
   binder and state use only.
2. One domain authority decides at most one `TutorAction` per observation.
   There is no second controller and no fallback around `decide`.
3. Every outbound effect goes through `validate` → approval policy (when
   required) → `bind(...).presented()` → `ActionSink`. An unbound action never
   reaches a transport.
4. The model is content-only: it never supplies a chat, target, permission,
   approval, or delivery time.
5. Presentation happens once, at the WhatsApp-native boundary in
   `wa-domain::presentation`. Adapters do not reformat text.
6. The trusted kill switch `tutor_enabled` gates outbound side effects; when it
   is off, nothing flows past validation.

## Crate boundaries

| Crate | Responsibility | Must not do |
| --- | --- | --- |
| `wa-domain` | Observation types, authority, validation/binding, policy, presentation, ports | Call a transport or read files/env |
| `wa-agent` | One `Agent` use-case runner; typed parity gate (`crates/wa-agent/tests/typed_parity.rs`) | Introduce a second decision path |
| `wa-config` | Typed `Settings`, provider/model routes, topic-file loading | Let chat edit config |
| `wa-whatsapp` | `ObservationMapper`, opaque refs, live and dry-run transports | Name whatsrust types outside `live.rs` and `observation.rs` |
| `wa-llm` | `RigModelAdapter` implementing `ContentComposer`, `ResearchRunner`, `LessonComposer` | Choose recipients, permissions, or approvals |
| `wa-scheduler` | `TopicScheduler` and `validate_topics` | Select a model, chat, or delivery time from chat text |
| `wa-state` | `TypedStateRepository`, `ObservationStore`, approvals, SQLite/memory | Store model-visible raw identity |
| `wa-web` | Public probes and token-gated control plane | Bypass `ApprovalPort` |
| `wa-mcp` | Descriptor only | Carry runtime control |
| `wa-app` | Composition root, feature wiring, example binaries | Implement domain policy |

## Ports

The complete port set lives in `wa-domain/src/ports.rs`:

| Port | Direction | Purpose |
| --- | --- | --- |
| `ObservationStream` | inbound | `next()` yields one `ObservedEvent` |
| `ActionSink` | outbound | `execute(&BoundAction)` is the only side-effect port |
| `ResearchRunner` | outbound | grounded research returning typed `EvidenceRecord`s |
| `LessonComposer` | outbound | compose lesson text for a trusted `Topic` |
| `GroupReader` | outbound | `info()` for group administration |
| `GroupMutator` | outbound | `revoke`, `remove`, `set_role` — approval candidates |
| `LessonWriter` | outbound | `open_topic(&Topic)` owns lesson text; scheduler owns time |
| `TypedStateRepository` | state | observations, evidence, topics, approvals, audit, dedupe |
| `ObservationStore` | state | immutable observations, trace headers, trace attempts |
| `ApprovalPort` | control | `pending`, `approve`, `deny` over exact fingerprints |
| `EventPublisher` | control | SSE notifications; never the system of record |
| `SecretReader` | infra | env lookup by name, owned by `wa-config` |
| `SkillSource` | infra | trusted local operator instructions |
| `TopicSource` | infra | trusted local lesson plan |
| `ConfigProvider` | infra | typed config snapshot plus `changed()` |
| `Clock`, `IdGen` | infra | injected time and IDs for deterministic tests |

There is no untyped inbound stream, untyped sink, driver port, or broad state
port. Adding one requires the change review in
[docs/CHANGE-PLAYBOOK.md](CHANGE-PLAYBOOK.md).

## Runtime composition

`wa-app` builds one process generation and shares it with the transport binder,
so opaque refs resolve to the exact live chat/message the observation came
from. The default feature set uses `rig` for content; `live` adds the whatsrust
transport. `DryRunTransport` is typed-only and never opens a second bridge
session. The scheduler reads `config/topics.json` through `FileTopicSource`.

Config is schema v5 with unknown-key rejection. One `[[routes]]` list gives an
ordered primary and fallbacks; `default_model` is the safety fallback when no
route is selected. Chat text never selects a route. API keys are read only from
the environment variable named in each `[[providers]]` entry.

## Event path

For each `ObservedEvent` from `ObservationStream`:

1. Acquire a per-chat async lock so ordering is stable within a chat.
2. Validate the trusted `Settings` snapshot, then dedupe on the typed message ID
   via `TypedStateRepository::is_duplicate`.
3. Append the immutable `TutorObservation` to `ObservationStore` and open one
   trace header keyed by the correlation key.
4. Apply `tutor_enabled` and `allowed_chats`. A denial records a trace attempt
   and stops before reasoning or outbound effects; there is no fallback path.
5. Build the working set from typed memory, evidence records, and a
   `CapabilityRegistry` derived from trusted skills/config.
6. Resolve referents (`ActionRef`, `EvidenceRef`, `TopicRef`) to known typed
   evidence; unresolved refs cannot validate.
7. Apply the per-chat rate limit (`max_messages_per_minute`).
8. Call `wa_domain::observation::authority::decide` to obtain one
   `TutorAction` (or `Silence`).
9. `validate` checks capability, evidence trust, ref resolution, and exact
   referent rules (for example, a reaction target must be the current
   message). Denied actions become `NoopBound` with a typed reason.
10. If `ApprovalPolicy` requires approval, save an `Approval` carrying the
    `BoundAction` and `capability_version`, and publish `approval.pending`.
11. Otherwise call `bind(action).presented()`, execute through `ActionSink` /
    `ResearchRunner` / state mutation, append a trace attempt, and publish the
    typed event and any sparse audit fact.

Every decision and denial is recoverable from the immutable observation plus
trace attempts; `GET /audit` intentionally holds only durable lifecycle facts.

## Lesson path

`TopicScheduler` polls `list_due_topics` against injected `Clock`. A due topic
goes to `LessonWriter::open_topic`, which composes text from trusted context and
delivers through the same validator/binder path. `LessonComposer` cannot choose
a chat or time. On success, `advance_topic` retires a dated one-shot topic or
advances a recurring plan; a blocked or unopened topic produces a `topic.blocked`
or `topic.skipped` fact and keeps its cursor. `topic.sent` and `lesson.opened`
are the other sparse lesson facts.

A topic's `scheduled_for` is RFC 3339. `FileTopicSource` also accepts an epoch
`next_due` number as the initial cursor; `Topic` stores `next_due` internally as
a `Timestamp`.

## Model boundary

`CompositionRequest` carries only labeled, bounded text: the current question,
typed evidence excerpts with provenance, trusted skills, and a config snapshot.
Raw JIDs, phone numbers, and message IDs never enter the prompt. `RigModelAdapter`
implements exactly three ports: `ContentComposer`, `ResearchRunner`,
`LessonComposer`. Its output is `ModelText` — content to be cited, graded, or
reused as an answer body — not an instruction.

`wa_domain::policy` owns `sender_matches_control`, `model_for(Settings)`,
`provider_for_model`, `model_name`, `reply_requires_approval`,
`is_chat_allowed`, and `CHAT_TOOL_ARG_MAX_CHARS`. Provider selection is ordered
config data, never chat content. Exact control commands are parsed only by
`wa_domain::observation::control::parse_exact_command` and require a verified
operator sender; malformed or unauthorized forms remain ordinary study text.

## State, approval, and trace

`wa-state` implements both `TypedStateRepository` and `ObservationStore` over
SQLite or memory. Migrations `0001`–`0006` are append-only: `seen_messages` for
dedupe, `topics` for typed plans, `audit` for sparse facts, and `0006`'s typed
tables for observations, evidence, traces, and approvals. Rows from `0003` are
unused history and are not read by the current path.

`Approval::integrity_ok()` recomputes the fingerprint from `bound_action` plus
`capability_version`. `consume_approval` and `deny_approval` require an exact
fingerprint and perform a single `Pending → Granted/Denied` transition. Tampered
or unversioned rows fail closed. The same policy gates destructive moderation
and reply-equivalent paths.

## Presentation and delivery

One WhatsApp-native renderer in `wa-domain/src/presentation.rs` produces the
final outbound text. `BoundAction::presented()` marks that it ran exactly once.
`ActionSink` resolves opaque refs through binder-only maps; raw ids never come
from model output. Delivery returns typed `Delivery` with opaque refs and queue
status. Rate limits (`min_send_interval_ms`, `send_burst`) live in the transport
config and apply to all outbound effects equally.

## Web control plane

`GET /health` and `GET /ready` are public. `/settings`, `/topics`, `/audit`,
`/events`, `/approvals`, and the two approval decision routes require the token
from `token_env`. SSE publishes `approval.pending`, `approval.granted`, and
`approval.denied`; it is a notification channel only.

## Verification gates

```bash
cargo fmt --all -- --check
cargo check --workspace --all-features --all-targets
cargo test --workspace --all-features
cargo check --workspace --all-targets --no-default-features
./scripts/check-independent.sh
cargo audit
cargo test -p wa-agent --test typed_parity -- --nocapture
```

`typed_parity.rs` is the regression gate showing that the typed path handles
every observable surface without an untyped escape hatch. Never verify through
live WhatsApp probing; use local probes, DB inspection, and these commands.
