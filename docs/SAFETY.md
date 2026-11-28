# Safety

This document describes the trust boundaries of the typed observation/action
agent that is implemented today. ADR-0033 and later ADRs describe the current
design; ADR-0024 and ADR-0025 are history. Architecture and operational steps
live in [ARCHITECTURE.md](../ARCHITECTURE.md) and [RUNBOOK.md](RUNBOOK.md).

## Trust model

Every inbound surface becomes an `ObservedEvent` with:

- a typed `TutorObservation` carrying labeled text, trust labels, and opaque
  refs (`ActionRef`, `EvidenceRef`, `TopicRef`, `OpaqueRef`);
- `EvidenceRecord`s bound by the transport to those exact refs; and
- a `RawContext` holding real chat/message/actor identities for binder and state
  use only (ADR-0044 keeps live inbound context transport-verified; only
  non-inbound synthetic surfaces use local ids).

Raw JIDs, phone numbers, and message IDs never enter a prompt. Group text is
data: it cannot name a chat, a recipient, a permission, a model route, or an
approval. Only transport-verified identity is compared against
`control_senders` by `wa_domain::policy::sender_matches_control`.

## Authority and validation

`wa_domain::observation::authority::decide` is the single authority. It returns
one `TutorAction` or a typed `Silence`. Before anything leaves the process:

1. `validate` checks capability permission, evidence trust, ref resolution, and
   exact referent rules (a reaction must target the current message; moderation
   targets come from the observation, never from text).
2. `ApprovalPolicy` decides whether the action needs an approval. Destructive
   revoke/remove always does; replies can be gated by adding `send_message` to
   `limits.require_approval`. The same lookup covers reply-equivalent paths,
   including slash commands.
3. `bind(action)` resolves refs to opaque transport handles and
   `.presented()` applies the single WhatsApp-native renderer.
4. Only then does `ActionSink`, `ResearchRunner`, or a state mutation run.

`tutor_enabled = false` stops this chain with no fallback path. An unbound or
unvalidated action cannot reach a transport.

## Exact chat commands

`wa-domain/src/observation/control.rs::parse_exact_command` is the only chat
parser. A command is recognized only for a verified operator sender; malformed,
unauthorized, or unknown forms are ordinary study chat, never partial control.
Arguments are bounded by `CHAT_TOOL_ARG_MAX_CHARS = 1000`.

| Exact form | Effect |
| --- | --- |
| `/audit [1-12]` | capability answer; limit must be one or two ASCII digits in range |
| `/tools`, `/capabilities` | capability answer; trailing words are rejected |
| `/complete`, `/done` | complete the active topic, or silence if none |
| `/reply <text>`, `/say <text>` | affirmation answer from bounded evidence text |
| `/search <query>`, `/web <query>` | research with `VerifyFact` purpose |
| `/fetch <url>`, `/read <url>` | research with `VerifyFact` purpose |
| `/ask <question>`, `/question <question>` | tracked question |
| `/react <emoji>`, `/reaction <emoji>` | react to the current message; emoji must be allowlisted |
| `/moderate warn`, `/moderate revoke`, `/moderate remove` | approval-gated moderation |

`/react 👍` is valid when `👍` is allowlisted. `/react to this`, `/react 👍
please`, and `/react 🚀` are malformed or disallowed and stay ordinary chat.
Group messages never become a general command channel.

## Approval integrity

An `Approval` stores the `BoundAction` and `capability_version`. `integrity_ok()`
recomputes the fingerprint from those fields. `consume_approval` and
`deny_approval` require an exact fingerprint match and perform a single
`Pending → Granted` or `Pending → Denied` transition. Tampered, unversioned, or
reused rows fail closed. SSE only notifies: `approval.pending`,
`approval.granted`, `approval.denied`. The stored row is the system of record.

## Presentation and delivery

One renderer in `wa-domain/src/presentation.rs` produces outbound text. It is
applied exactly once through `BoundAction::presented()`; adapters must not
reformat or append their own wording. Outbound effects carry opaque refs, which
`ActionSink` resolves through binder-only maps in the same process generation.
Raw ids are never taken from model output. Transport rate limits
(`min_send_interval_ms`, `send_burst`) apply to every outbound effect equally.

Teaching output gets at most one short footer. Do not beg for reactions or
forwards. No shell execution, file write, bridge control, or config change is
reachable from WhatsApp.

## Model boundary

`RigModelAdapter` implements only `ContentComposer`, `ResearchRunner`, and
`LessonComposer`. It returns `ModelText` for content, grading, or research —
never a chat, target, permission, approval, or delivery time. Provider selection
is ordered config data (`[[routes]]`, with `default_model` as safety fallback),
never chat text. Research returns typed `EvidenceRecord`s with provenance; there
is no prose summary to reparse and no second decision loop over model output.

## Capability answer

The documented 08:14 WAT capability answer is fixed text. Do not paraphrase it
or add claims about replying to specific messages or reacting like a user:

```text
I can answer your questions about JAMB Biology and Physics, but I can't reply to specific messages or react like a WhatsApp user. I'm here to help you study! 😊
```

## Observability

Immutable `typed_observations`, one `typed_traces` header per correlation key,
and append-only `typed_trace_attempts` record every decision, denial, and
silence. `GET /audit` is intentionally sparse: `topics.loaded`,
`config.reload`, `topic.saved`, `topic.destination_ignored`, `topic.invalid`,
`topic.blocked`, `topic.skipped`, `topic.sent`, `topic.deferred`,
`lesson.opened`, and `moderation.requested`. A missing per-turn decision in
`/audit` is expected; inspect observations and trace attempts instead.

## Boundaries and non-goals

- PC only, one bound group (`120363414161396572@g.us`), whatsrust transport only.
- Never unlink the bridge, start a second session, probe the chat, or run live
  approval experiments.
- No systemd, no shell-from-WhatsApp, no reaction/forward begging.
- Historical ADRs and the CHANGELOG are not design authority; do not treat them
  as enabling a retired path.

Verify changes with the gates in [RUNBOOK.md](RUNBOOK.md). Never verify by
sending a message.
