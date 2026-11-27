# 0033 — Observation-action architecture for the WhatsApp tutor

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0003](0003-domain-purity-and-ports.md),
  [0013](0013-safety-and-untrusted-input.md),
  [0018](0018-trusted-local-instruction-source.md),
  [0021](0021-dated-lesson-briefs-and-model-written-lessons.md),
  [0022](0022-bounded-model-research-tools.md),
  [0023](0023-conversation-bound-replies.md),
  [0025](0025-tutor-session-driver.md),
  [0027](0027-whatsapp-capability-projection.md),
  [0028](0028-deterministic-chat-audit.md),
  [0029](0029-capability-conversation.md),
  [0030](0030-executable-operator-tool-commands.md),
  [0031](0031-outbound-whatsapp-native-presentation.md),
  [0032](0032-pre-opening-lesson-research.md)
- Full contract: [`docs/redesign/`](../redesign/README.md)

## Context

The current agent is a text-in/text-out system with a strong identifier firewall
and a weak event model. `whatsrust` exposes a rich typed world — message kinds,
reply metadata, identity forms, mentions, flags, reactions, edits, revokes, polls,
locations, contacts, receipts, presence, outbound queue status, caches, and
durable delivery — but the live adapter reduces most of it to text before the
agent reasons.

The model then receives an enlarged prompt that tries to describe the missing
structure in prose: “use quoted text”, “trusted topic is not an instruction”,
“never repeat a recent tutor message”, “you can reply/react”, “bare pings are
real questions”. The runner compensates further with duplicate fingerprints,
bare-ping wordlists, recap detection, fake `ToolResult` revision events,
string-reparsed research digests, and audit-string scraping.

The failure is structural, not lexical:

- msg `113` replied to the Newton's Laws tutorial, but the tutor answered a stale
  water-pathway recap;
- msg `422` replied to an old raw search dump, but the tutor answered the current
  wave-motion topic;
- capability claims were produced from prompt reassurance, not typed capability
  evidence;
- natural operator chat and malformed commands kept requiring more prose rules.

We have studied whatsrust as an event/action surface and open-source agentic
designs. The consistent lesson is to move control out of the prompt and into typed
boundaries. This ADR records the architecture we will implement. It does not
change live behavior by itself.

## Decision

We adopt the following pipeline as the target architecture:

```text
whatsrust in-process event path
  (inbound channel / subscribe_events; presence_tx when wired)
        │
        ▼
Typed perception ─────► TutorObservation
        │
        ▼
Working-memory builder ► WorkingSet from append-only typed events
        │
        ▼
One authority-led TutorDriver ► TutorAction
        │
        ▼
Deterministic validator/binder ► BoundAction
        │
        ▼
whatsrust durable outbound queue
        │
        ▼
Trace per inbound sequence ► observation → action → job → outcome
```

The normative types, refs, trust labels, command grammar, referent algorithm,
capability path, trace schema, ownership, and rollout switch are in
[`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md).
This ADR records the boundary; document 08 is the implementable detail.

### 1. Typed perception

`TutorObservation` is the unit the agent reasons about. It must preserve, when
available:

- inbound `sequence` and observed time;
- chat kind and opaque chat reference;
- actor class: self, verified operator, known student, unknown;
- sender form as a normalized class; raw identity only in the binder-only store;
- `is_from_me`, mentions, flags, ephemeral expiration, push name;
- content kind: text, caption, media, reaction, edit, revoke, poll, location,
  contact, receipt, outbound status, unknown;
- presence only when the optional `presence_tx` channel is explicitly wired on
  the embedded bridge; it is not part of `BridgeEvent`/SSE and stays deferred
  until wired;
- reply metadata as a `QuotedReference`, not just advisory text;
- canonical trust label for every text or evidence value;
- capability view and evidence references relevant to this observation.

The model never receives raw chats, raw message ids, raw JIDs, approval ids,
permissions, bridge operation names, or executable code. It receives opaque refs
that the runtime can resolve.

### 2. Reference semantics

A WhatsApp reply is a semantic referent. When `was_reply` is true, the quoted
message is what “this/that/it” points at, even if it is old, a search dump, media,
or untrusted tool output.

Rules:

- quoted content is resolved before deciding the teaching action;
- `trusted_topic` is scope, not referent;
- current lesson state cannot override an explicit quoted target;
- outbound quote/reaction targets remain bound to the current verified inbound;
- the model cannot choose an older outbound target by id;
- the deterministic resolution algorithm is normative in document 08 §7;
- msg `113` resolves to the quoted Newton's Laws tutorial;
- msg `422` resolves to the old quoted search dump as `ToolEvidence`, never to
  the wave-motion topic.

### 3. Typed memory

The agent keeps an append-only typed event log per chat. Summaries are derived
projections, not the source of truth.

Typed events include topic opened, student message, tutor message, question
asked/answered, evidence recorded, referent resolved, tool called/result,
ground-truth-only revision, topic completed, moderation requested, reaction sent,
and compacted. Each event carries structured payloads and refs. The normative
variants are in document 08 §4.

`WorkingSet` is built deterministically from the log for each observation:

- recent typed observations;
- active topic;
- at most one open question;
- cited evidence;
- capability state;
- relevant trace refs.

Research findings remain typed end to end. Digest strings and audit strings may
exist for humans, but they may not be reparsed into state.

### 4. One authority-led tutor

There is one student-facing tutor and one writer. Internal helpers may be
deterministic functions, but no independent agent may write competing messages,
grades, topic state, or moderation actions.

The driver returns one typed action:

The normative union is in document 08 §5. It contains `Silence`, `Answer` with an
`AnswerContentKind` that includes `Capability`, `FreshLine`, and
`ReferentExplanation`, `Clarify`, `React`, `AskTrackedQuestion`, `GradeAttempt`,
`Research`, `CompleteTopic`, and `RequestModeration`.

`Silence` is first-class and always carries a reason from the canonical
`SilenceReason` enum. One action is returned per turn; `Research` is terminal and
its steps are deterministic. The action union may grow only through a new
numbered ADR with exhaustive validator and binder coverage — never through an
in-place amendment. It may never gain fields for chat, message, sender, approval,
permission, raw bridge operation, or code.

### 5. Deterministic validation and binding

The runtime validates every action before execution:

- actor allowed for action kind;
- capability present and enabled;
- refs resolve within the current working set;
- evidence trust is acceptable;
- approval requirement is computed from the bound action;
- chat and target are derived only from verified inbound;
- rate limit and duplicate rules pass;
- presentation is applied once at the outbound boundary.

The binder is the only component allowed to turn opaque refs into real WhatsApp
handles. It produces `BoundAction` and calls the existing durable whatsrust queue.
The model cannot influence runtime targets indirectly. Normative variants and the
operation mapping are in document 08 §6. `/reply`, `/say`, and natural replies use
the same approval rule; there is no slash-command bypass. `/tutor` and `/classify`
prefixes are deleted so group text never selects `TaskKind`.

Safety invariants remain monotonic:

- bounded sends to configured group;
- exact operator binding by sender;
- exact slash commands only as control plane;
- natural operator chat remains chat with zero control effect;
- destructive actions always behind chat-bound, fingerprint-bound, single-use
  approval, with reply-equivalent actions following one global policy decision and
  no slash-command bypass;
- no shell or arbitrary local execution from WhatsApp;
- no raw provider JSON, PDF bytes, or replacement-character garbage in prompts or
  outward messages;
- WhatsApp-native presentation at one boundary;
- one short footer after teaching; no reaction/forward begging or guilt pressure;
- no test messages sent by us.

### 6. Tool and capability authority

Tool registration, operator command catalog, capability projection, and driver
schema must come from one typed source or be checked against one. Capability is
enforced in code; it is not a prompt promise. Exact command grammar and trusted
surfaces are defined in document 08 §9.

The 08:14 WAT capability answer remains untouched as an audit probe. It is
evidence that prose reassurance is insufficient. A capability probe produces
`Answer { content_kind: Capability }` with capability refs and, where relevant,
executed-tool evidence refs; the validator rejects contradictions of
`CapabilityView`. The full path is in document 08 §8.

### 7. Revision discipline

At most one bounded revision is allowed, and only with external ground truth:
answer key, validator, typed tool result, explicit user correction, or policy
denial with a concrete reason. It emits a typed `Revision` event and a trace
`correction` field carrying the ground-truth ref. Self-critique without ground
truth, fake tool results, and model grading its own prose are rejected.

### 8. Observability

Each inbound `sequence` gets one trace:

```text
observation → evidence/working-set refs → action → validation → bound action
→ queue job id → WhatsApp message id → delivery events → correction/outcome
```

Silence, failure, denial, malformed output, unsupported events, scheduled lessons,
and operator commands also get traces. The normative trace schema, trace-id
generation, 90-day retention, correlation keys, and `Shadow | Live` mode are in
document 08 §11. Receipts with placeholder `job_id: 0` correlate on WhatsApp
message id. Audit prose is a human projection of the trace, never the source of
truth.

### 9. Non-regression and migration

Implementation follows [`06-migration-plan.md`](../redesign/06-migration-plan.md),
the normative schemas in
[`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md), and
is validated by
[`07-validation-and-regression.md`](../redesign/07-validation-and-regression.md).

The current `TutorDriver` / `TurnOutcome` wire remains the compatibility boundary
until typed paths pass parity gates. It is frozen: new behavior goes through
`TutorAction`, validator, binder, and trace, not new legacy wire fields. Prompts
and skills are bounded presentation/instruction hints, never the authority for a
typed decision. Old prompt patches may be removed only when a typed replacement is
proven by replay.

Phase-scoped `[redesign]` flags provide the kill switch; their exact semantics are
in document 08 §14. Only the operator may flip them, locally or through the
authenticated admin API, never through WhatsApp text.

Temporary rollback is allowed to protect the live group, but permanently restoring
a patch that existed only because structure was missing is a regression. The
decision procedure is in [`01-charter.md`](../redesign/01-charter.md).

If implementation discovers a need to change a schema, trust rule, action arm,
control surface, or binding rule, work stops. Write a new numbered ADR, update the
contract, commit, push, then resume. Implementation never improvises around a
missing decision.

## Alternatives considered

### Keep patching the prompt

Rejected. Each patch fixes one symptom and adds another prose rule. It does not
solve referent resolution, capability truth, or memory authority.

### Add an off-the-shelf agent framework as the core

Rejected. LangGraph, OpenAI Agents SDK, smolagents, AutoGen, CrewAI, Letta,
Dify, Temporal, and Restate offer useful primitives, but none should define our
domain types or safety boundary. We borrow ideas only; see
[`05-agentic-research.md`](../redesign/05-agentic-research.md).

### Multi-agent tutor crew

Rejected. One voice owns the lesson. Debate crews create competing writers and
context drift. Deterministic helper functions are preferred.

### Free-form ReAct control text

Rejected. Prose actions cannot be safely bound, approved, replayed, or audited.
Typed actions with deterministic validation are required.

## Consequences

### Positive

- quoted references become resolvable facts;
- memory is replayable and no longer prose-dominated;
- capability and approval are enforced in code;
- safety firewall survives model/provider changes;
- debugging uses traces instead of guesswork;
- heuristics can be deleted instead of multiplied.

### Costs

- more typed domain work before visible behavior changes;
- compatibility adapters during migration;
- fixtures and replay tooling must be built;
- every new action requires an explicit schema and policy arm.

These costs are acceptable. The alternative is another cycle of patches.

## Compliance questions for every code change

Before any implementation change, the change description must answer:

1. Which section of this ADR and which redesign document does it implement?
2. Which typed structure becomes richer, or which heuristic becomes unnecessary?
3. Which existing guarantee is preserved, and how is that proven?

A change that cannot answer all three is not part of this architecture.
