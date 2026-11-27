# 05 — Agentic design research

We are not looking for a framework to copy wholesale. We are looking for the
primitive each serious agentic system uses to keep a model from becoming the
control plane. The design we choose must fit one local process, one WhatsApp
bridge, one tutor voice, and a hard identifier firewall.

## 0. The conclusion before the evidence

Across the useful designs, the same boundary keeps appearing:

> typed observation → one authority-led decision → bounded typed action →
> deterministic policy and binding → durable execution → replayable trace

What we currently have is closer to:

> flattened string + large prompt + prose tools + many local counters → text
> outcome → runner re-interpretation → send

The difference is not vocabulary. It is where authority, memory, and truth live.

## 1. ReAct: useful origin, wrong control plane for us

ReAct — Yao et al., *ReAct: Synergizing Reasoning and Acting in Language Models*
([paper](https://arxiv.org/abs/2210.03629), [text](https://arxiv.org/html/2210.03629v3))
— showed that a model can interleave reasoning traces, tool calls, and observations.
That was a real advance over pure text completion.

The limitation is exactly the part we must not inherit:

- the reasoning trace is prose, not a typed state machine;
- the action is often emitted as text that a parser later treats as control;
- the loop can rationalize its own previous step instead of checking ground truth;
- failing to act is indistinguishable from choosing silence;
- retries become prompt repairs rather than explicit state transitions.

Our current `wa-llm` step loop is a bounded ReAct-ish loop. It is safer than naive
ReAct because tools are typed and targets are `Current`, but the final wire, tool
accumulation, fallback regeneration, and fake revision events still show the same
weakness: **the model's prose-shaped output is doing work that should be typed.**

We keep the lesson: a model can decide among actions.
We reject: free-form thought/action text as the control plane.

## 2. Structured-output action models

BAML ([docs](https://www.boundaryml.com/docs/)), Instructor
([docs](https://python.useinstructor.com/)), and Outlines
([docs](https://outlines-dev.github.io/outlines/)) all push the same idea from
different angles:

- describe the output as a schema;
- parse and validate before the runtime acts;
- repair format errors mechanically;
- keep the application contract independent of the provider's chat dialect.

This is right for us, with one warning: **schema-valid is not semantically true.**
A model can produce a perfectly valid `Answer` action with the wrong referent, a
fabricated citation, or an unsafe implied target. Validation must cover both:

1. shape: is this an allowed `TutorAction`?
2. authority: is this action allowed for this actor, chat, capability, and state?
3. grounding: do its refs point to real observations/evidence?
4. binding: can the runtime bind it to verified runtime handles only?

That is why the action union must be small and the policy must be deterministic.
We do not need BAML as a dependency to adopt the idea; we need Rust enums,
serde schemas, and exhaustive matches.

## 3. Separation of perception, memory, decision, execution, and policy

The strongest systems keep these jobs apart even when one process implements all
of them.

| Job | Should own | Must not own |
|---|---|---|
| Perception | raw event admission, ordering, identity resolution, typed observation | teaching decisions, target selection |
| Memory | append facts, build bounded working set, derive summaries | authority, execution |
| Decision | choose one meaningful teaching action from typed state | raw ids, approvals, delivery |
| Policy | validate actor, capability, approval, rate limit, trust | prose persuasion |
| Execution | durable queue, retry, receipts, cancellation | semantic decisions |
| Trace | correlate observation → action → job → outcome | rewriting history |

Anthropic's *Building effective agents*
([essay](https://www.anthropic.com/engineering/building-effective-agents)) is
useful here: prefer the simplest composable pattern that works, make tools clear,
and add complexity only where the task actually needs it. Their warnings about
over-engineered agents apply to us directly. We are not building an autonomous
society of agents; we are building one tutor with good senses and a bounded hand.

OpenAI Agents SDK
([docs](https://openai.github.io/openai-agents-python/)) contributes the useful
idea of explicit handoffs/guards as code-level constructs, not prompt moods. We
borrow guards and typed tool boundaries; we do not adopt its handoff model because
we have one tutor voice, not a relay of specialists.

smolagents
([docs](https://huggingface.co/docs/smolagents/)) is valuable as a small,
inspectable loop with code/tool actions. We borrow its smallness and inspectability.
We reject executable code actions: there will be no shell or arbitrary Python in a
WhatsApp tutor.

## 4. Event-driven agents: observations, not just messages

Event-driven systems treat inbound facts as first-class values with source,
ordering, and type. LangGraph
([docs](https://langchain-ai.github.io/langgraph/)) is the clearest reference for
making state transitions explicit: nodes, edges, durable checkpoints, and a
well-defined current state. Restate
([docs](https://docs.restate.dev/)) and Temporal
([docs](https://docs.temporal.io/)) add durable execution semantics: a step is
retried without re-deciding the whole world, and side effects are recorded.

For us, the canonical observation source is whatsrust's **in-process** event path,
not `/api/history` or `/api/search`. In the embedded agent that means the
`WhatsAppInbound` mpsc channel and/or `WhatsAppBridge::subscribe_events()` on the
same bridge; SSE is the stock daemon's projection of that bus, not a separate
source we currently consume. History is flat and lossy: it keeps display text and
drops quote metadata, mentions, flags, raw identity, and structured media. The
in-process path carries `WhatsAppInbound`, outbound status, receipts, and sequence.
Presence is available only through a separate optional `presence_tx` channel and
must be wired explicitly before it is a live gate.

Design consequence:

- `sequence` is ordering truth;
- reply metadata is a referent, not advisory prose;
- receipts and presence are lifecycle observations, not student sentences;
- outbound status returns as observation, not as a new conversational instruction;
- a late media download cannot silently jump ahead of a newer text turn;
- dedup and replay are state transitions, not `if text == last_text`.

Dify ([docs](https://docs.dify.ai/)) and n8n/Langflow-style orchestrators show the
value of visual event pipelines and explicit nodes. We borrow the idea of a graph
with typed edges. We do not make a visual workflow the source of truth; our
contract lives in Rust types and ADRs, which can be tested and reviewed.

## 5. Memory: event sourcing first, summary second

Letta/MemGPT ([docs](https://docs.letta.com/)) pushed an important distinction:
working memory versus long-term memory, with the model able to edit structured
memory. Martin Fowler's event sourcing reference
([article](https://martinfowler.com/eaaDev/EventSourcing.html)) supplies the
stronger engineering rule for us: **append facts; derive projections.**

Our current `SessionSummary` is a string and is effectively the source of truth
for continuity. That is why a stale topic can beat a quoted referent. A better
shape is:

- `TypedEventLog`: append-only, per chat, with sequence and trust;
- `WorkingSet`: deterministically selected recent events, active topic, open
  question, evidence refs, and capability state;
- `SummaryProjection`: a derived convenience, never the only record of a fact;
- `Retrieval`: fetch typed events by opaque ref when a student points at history;
- `Compaction`: a checked projection that must preserve typed invariants.

This also fixes two current pathologies:

1. a `ToolResult` carrying `[R1]` text is no longer reparsed as state;
2. audit strings are no longer scraped with `split(" job=")` to recover topic state.

The model may read a projection. It may not mutate the log directly.

## 6. Approval gates and capability tokens

AutoGen ([docs](https://microsoft.github.io/autogen/)) is useful for studying
human-in-the-loop approval and explicit agent boundaries. CrewAI
([docs](https://docs.crewai.com/)) is useful as a warning: role-playing crews
produce fluent coordination, but for one tutor voice they create competing
writers and narrative drift.

For our safety model, approval must be:

- requested by an action kind, not by natural language;
- bound to the verified chat;
- bound to a fingerprint of the concrete action;
- single-use;
- checked immediately before execution;
- audited as allowed, denied, expired, consumed, or failed.

Capability is not a boolean in a prompt. It is a typed capability view generated
from the same source as tool registration and operator commands. If the model
cannot react, the action union should not offer a valid `React` action in that
state. If it can, real executed tool evidence must be available so the 08:14
capability lie cannot be regenerated by reassurance alone.

We keep the existing firewall:

> model proposes content and meaningful teaching actions; runtime binds chats,
> message ids, senders, approvals, permissions, and delivery.

## 7. Reflection and revision only with ground truth

Self-reflection loops help when there is an external check: an answer key, a
validator, failing tests, a compiler, a tool result, or an explicit user
correction. They become patch machinery when the same model grades its own prose
and rewrites it until it feels better.

Our fake `ToolResult` revision path is the clearest example: it injects a
synthetic event to force fresh wording after duplicate suppression. That is not
ground truth. It is obedience theater.

Allowed revision:

- answer key says the chosen option is wrong;
- typed validator rejects an action ref;
- fetch result returns a different authoritative line;
- student says “you listed 4 here” while quoting the exact message;
- deterministic policy denies action and gives a reason.

Not allowed:

- “critique your answer and improve it” with no external checker;
- another agent opinion used as truth;
- prompt scolding;
- more wordlists.

## 8. One authority-led tutor, not a debate crew

Cognition's *Don't Build Multi-Agents*
([essay](https://cognition.ai/blog/dont-build-multi-agents)) argues for context
continuity and a single coherent thread of work. That matches this product.
Students expect one tutor who knows what it just said and leads the lesson.

Internal roles may exist as deterministic functions:

- `resolve_referent`
- `select_working_set`
- `validate_action`
- `bind_action`
- `project_summary`

They may not be independent conversational agents writing to the group. No
debate, no committee, no second voice grading the first in public. If we need a
checker, it is a typed validator with ground truth.

## 9. Minimal architecture for this project

```text
whatsrust in-process event path
  (inbound channel / subscribe_events; presence_tx when wired)
        │
        ▼
Perception adapter ──► TutorObservation { sequence, actor, trust, kind, refs... }
        │
        ▼
Working-set builder ─► recent typed events + topic + open question + evidence
        │
        ▼
One TutorDriver ─────► TutorAction { Silence | Answer | Clarify | React |
                                      AskTrackedQuestion | GradeAttempt |
                                      Research | CompleteTopic |
                                      RequestModeration | ... }
        │
        ▼
Deterministic validator ─► policy + capability + approval + ref checks
        │
        ▼
Binder ────────────────► verified chat/current message/runtime handles only
        │
        ▼
whatsrust durable queue ─► sent/delivered/read/played/failed observations
        │
        ▼
Trace per inbound sequence ─► observation → evidence → action → job → outcome
```

### Observation rules

- Preserve envelope fields: sequence, chat kind, actor form, `is_from_me`, flags,
  content kind, reply metadata, mentions, timestamps.
- Label trust: direct group text, quoted group text, tool evidence, operator
  config, self message, receipt.
- Expose opaque refs, not raw ids. The model may say `evidence_ref: E3`; it may
  not say a WhatsApp message id or participant JID.
- Resolve quoted referents before decision. “This” means the quoted object when a
  reply exists.

### Action rules

- `Silence` is explicit and reasoned.
- No action carries a chat, raw message id, sender jid, approval id, permission,
  bridge operation, or code.
- Every outward action has one owner: the use case.
- Every action is validated before it can affect state.
- One bounded revision only when external ground truth exists.

### Trace rules

- One trace id per inbound `sequence`.
- Record the observation, working-set refs, action, validation result, bound job,
  delivery status, and correction/outcome.
- Trace entries are typed; audit prose is a human projection, not state.

## 10. Framework-by-framework verdict

| Reference | Borrow | Do not borrow |
|---|---|---|
| **ReAct** | model can interleave decisions and tool observations | prose reasoning as control; open-ended tool text |
| **LangGraph** | explicit state graph, checkpoints, typed transitions | graph as a substitute for domain types |
| **OpenAI Agents SDK** | guards, typed tools, clear traces | handoff crews for one tutor voice |
| **smolagents** | small inspectable loop | executable code actions |
| **AutoGen** | human approval boundaries, explicit roles | multi-agent chatter as truth |
| **CrewAI** | bounded role definitions if ever needed | role-playing committee for student-facing answers |
| **Letta/MemGPT** | working vs long-term memory, structured memory | model-owned mutable truth without validation |
| **Temporal / Restate** | durable steps, retries, idempotency | new runtime dependency before we need multi-process durability; whatsrust queue already gives us local durability |
| **BAML / Instructor / Outlines** | schema-first outputs, parser validation | treating parse success as correctness |
| **Anthropic effective agents** | simplest composable pattern, good tool docs | adding complexity for its own sake |
| **Cognition** | one context thread, one writer | multi-agent debate |
| **Dify / n8n / Langflow** | event-node thinking | visual workflow as source of truth |
| **whatsrust itself** | rich typed events and durable outbound queue | flat history/search as perception; MCP as canonical surface until gaps are fixed |

## 11. Five principles we adopt before writing code

1. **Preserve structure at the boundary.** If whatsrust knew it, the agent should
   not throw it away before deciding.
2. **Make the action union small, typed, and target-free.** Silence is a real
   action; raw identities are never model data.
3. **Put authority in deterministic code.** Policy, approval, binding, and
   delivery are not prompt sentences.
4. **Append facts, derive summaries.** Working memory is a selected projection of
   a typed event log, not prose that silently wins arguments.
5. **Trace every sequence.** If we cannot replay observation → action → job →
   outcome, we are back to guessing and patching prose.

These principles are now contract law under
[01 — Improvement charter](01-charter.md) and
[ADR-0033](../adr/0033-observation-action-architecture.md).
