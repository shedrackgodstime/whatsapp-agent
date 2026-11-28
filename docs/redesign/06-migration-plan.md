# 06 — Migration plan

This is the only approved implementation sequence for the redesign. Each phase
must be complete and green before the next begins. No phase may remove a safety
guarantee to make a behavior appear fixed. ADR-0036 amends Phases 2–7 into one
replacement-first clean-cutover track; the phase map below reflects that
amendment.

The live process stays on the current build until a phase passes its gate. We do
not restart for experiments. We do not run a second bridge. We do not send test
WhatsApp messages.

## Governing rules

1. Add the typed structure first.
2. Keep the old path non-authoritative until the new path has parity evidence,
   then delete it in the same cutover that makes the typed path authoritative.
3. Shadow and replay the new path against recorded/real observations; compare
   actions and traces, not just final text.
4. Remove a heuristic only after its missing structure is proven present.
5. Every phase ends with a replayable trace and a changelog entry.
6. A temporary `tutor_enabled = false` protects the group; it is never a return
   to legacy behavior and never a permanent fix.

## Phase map

| Phase | Name | Live behavior change | Main exit gate |
|---|---|---|---|
| 0 | Written contract accepted | none | docs committed and pushed |
| 1 | Typed observation foundation | none | all recorded scenarios produce typed observations; safety invariants unchanged |
| 2 | Typed memory and evidence | none | old summary path still works; projection preserves typed facts |
| 3 | Typed action union | none | old `TurnOutcome` adapter passes all existing contract tests |
| 4 | Deterministic validation and binding | none | model cannot reach raw ids/approvals in any test |
| 5 | Authority-led driver | none until cutover | msg 113/422-style referent cases resolve correctly in replay |
| 6 | Durable trace and lifecycle observations | none until cutover | one trace per inbound sequence, including silence and failures |
| 7 | Clean cutover and legacy retirement | typed path authoritative; legacy deleted | parity gate passed; config schema v5; zero legacy paths |
| 8 | Contract completion | final | no remaining prose-as-state; docs and code agree |

ADR-0036 governs Phases 2–7 as one track: no new feature logic is added to a
legacy module, and legacy deletion occurs only after the full parity gate passes.

---

## Phase 0 — Written contract accepted

### Scope

- `docs/redesign/*`
- `docs/adr/0033-observation-action-architecture.md`
- ADR index, change playbook, changelog

### Exit gate

- all contract docs committed and pushed;
- no runtime files changed in this phase;
- no secrets or live token values in docs;
- `git diff --check` clean.

This phase is complete; see Phase 8 and the final changelog entry for acceptance evidence.

---

## Phase 1 — Typed observation foundation

### Goal

Stop losing whatsrust's envelope at the transport→agent boundary.

### New structures

The normative schemas are in
[08 §1–3](08-type-and-policy-schemas.md): `TutorObservation`, `QuotedReference`,
labeled values, opaque refs, content payloads, capability view, and trust labels.
Do not implement a second draft from this phase document. Key requirements:

- `sequence` and `trace_ref` are mandatory;
- every text/evidence value carries a canonical `TrustLabel`;
- raw identity stays in the binder-only store;
- quoted content is a typed `QuotedReference` with resolution status;
- transport-only bytes and raw ids never reach model input.

### Crates/files

- `wa-domain`: add observation types and ports; no behavior change.
- `wa-whatsapp`: add a rich mapper from `WhatsAppInbound` to `TutorObservation`.
- `wa-agent`: accept observations alongside `Inbound` behind a feature/config gate.
- `wa-state`: add a typed observation/trace store with backward-compatible
  migration.
- `wa-contracts`: conformance tests for observation fidelity.

### Rules

- Keep raw ids in the binder-only store. The model sees opaque refs only.
- `sequence` is mandatory for ordered events.
- A reply creates a `QuotedReference`; it is never flattened into prose alone.
- Reactions, edits, revokes, polls, receipts, outbound status, and media become
  typed observations even if the current tutor path ignores them.
- Presence is a separate optional source: before it is an exit gate, create the
  presence channel and set `BridgeConfig::presence_tx` on the embedded bridge.
  Without that wiring, presence stays deferred and is not claimed as live.
- Natural operator chat keeps `ActorClass::VerifiedOperator` but has
  `TrustLabel::DirectGroupText` and zero control effect. Only exact authorized
  slash commands become `ControlCommand`.
- The perception source is the same embedded bridge's in-process channel and/or
  `subscribe_events()`. Never start a second bridge or session to obtain events.

### Exit gate

- Fixtures for msg `112`/`113`, msg `359`/`422`, bare `?`, `/react 👍`,
  `/react to this`, reaction-only, media caption, edit, revoke, receipt, outbound
  status, and presence all produce deterministic observations; presence fixtures
  are valid only after `presence_tx` is wired.
- Observable live behavior is unchanged when the gate is off.
- No raw JID, stanza id, approval id, permission, byte payload, or provider JSON
  reaches `TutorRequest` or any model-visible fixture.
- Fixture storage follows [08 §13](08-type-and-policy-schemas.md).

---

## Phase 2 — Typed memory and evidence

### Goal

Make memory a projection of typed facts, not a string that argues with the quoted
message.

### New structures

The normative `TypedSessionEvent`, `WorkingSet`, and `ReferentResolution` shapes
are in [08 §4](08-type-and-policy-schemas.md). Include the `Revision` variant for
ground-truth-only repair and the `ReferentResolved` variant with status and
confidence. `WorkingSet.observations` is `Vec<OpaqueMessageRef>`, not a new
untyped ref name.

### Rules

- `SessionSummary` becomes a derived projection. It may be shown to the model, but
  no typed fact may exist only inside it.
- Research findings stay typed through the pipeline. No `[R1]` digest reparsing.
- Open questions carry typed answer candidates; “next text is the answer” is
  replaced by a deterministic `QuestionAnswered` only when the observation and
  policy support it.
- Every stored excerpt keeps provenance: authority, source kind, fetched time,
  topic relation, trust.
- Audit remains a human projection. `split(" job=")` and similar parsing are
  banned as state sources.

### Exit gate

- Old sessions still load; new typed events coexist with legacy events.
- Compaction preserves a testable invariant set: active topic, open question,
  latest referents, evidence refs, capability state.
- Shadow replay produces the same legacy summary when requested, plus a typed
  working set that resolves the msg `422` referent to the search dump.

---

## Phase 3 — Typed action union

### Goal

Give the model a small action language instead of multiple overlapping prose
outputs and side-effect counters.

The normative action union is in [08 §5](08-type-and-policy-schemas.md). It
includes `Answer` content kinds (`Explanation`, `Recap`, `FreshLine`, `Capability`,
`ReferentExplanation`, and others), `React` with a validation-only target ref, and
the canonical `SilenceReason` enum. Do not implement a second draft from this
phase document.

### Compatibility adapter

Until rollout, `TutorAction` is translated into the existing `TurnOutcome` and
tool intents. This is deliberate: the old wire remains the live compatibility
boundary while the new decision shape is tested.

### Rules

- `TutorAction` cannot contain a chat, message id, sender jid, approval id,
  permission, raw bridge op, URL that becomes authority, or executable code.
- `Silence` must carry a reason from canonical `SilenceReason` in 08 §5.
- One action per turn. `Research` is terminal; compound behavior comes from
  deterministic steps, not a model-authored batch.
- Bare pings follow 08 §10: one `FreshLine` per configured window, then
  `Silence { PresencePingLimit }`; duplicates use `Silence { Duplicate }`. No fake
  `ToolResult` revision.
- Capability probes follow 08 §8: `Answer { content_kind: Capability }` must carry
  capability refs and, where relevant, executed-tool evidence refs.
- Content is model-owned; targets and permissions are runtime-owned.

### Exit gate

- Existing `TutorDriver` contract tests pass through the adapter.
- Golden cases produce expected typed actions in replay:
  - msg `113` → explain quoted Newton's Laws tutorial;
  - msg `422` → resolve old search dump, not wave topic;
  - `/react to this` → malformed command, chat path, not `React`;
  - operator natural “can you react 👍?” → chat, not command;
  - bare `?` → `FreshLine` within the window, then `Silence { PresencePingLimit }`;
  - capability probe → `Answer { content_kind: Capability }` with refs, never a
    contradiction of `CapabilityView`.
- Fallback providers cannot generate extra side-effect actions.
- Exit evidence is the replay report plus zero unexplained action divergences.

---

## Phase 4 — Deterministic validation and binding

### Goal

Turn the identifier firewall and approval rules into a single typed gate.

### Validator checks

1. action shape is allowed for this driver state;
2. actor is allowed for this action kind;
3. capability is present and enabled;
4. refs resolve inside the current working set;
5. evidence refs exist and have acceptable trust;
6. approval requirement and fingerprint are computed from the bound action;
7. chat and target are bound from verified inbound;
8. rate limits and duplicate rules pass;
9. outbound presentation has not been applied twice;
10. silence reasons are preserved in the trace.

### Binder outputs

The normative `BoundAction` variants and whatsrust operation mapping are in
[08 §6](08-type-and-policy-schemas.md). `StateBound` uses a concrete mutation
variant (`CompleteTopic`, `RecordModeration`, `RecordAnswer`, `RecordRevision`), not
an inline `topic_ref | moderation_ref` pseudo-type.

### Rules

- The binder is the only code allowed to convert opaque refs into real ids.
- Outbound quote/reaction targets always come from the current verified inbound,
  even when the student pointed at an older message.
- Approval is checked again after binding, using a fingerprint of the bound
  action and chat. `/reply`, `/say`, and natural replies share the same rule; there
  is no slash-command bypass.
- `/tutor` and `/classify` text prefixes are deleted. Group text never selects
  `TaskKind`; provider routing belongs to config/model, not sender wording.
- Exact command grammar and trusted-surface effects follow 08 §9.
- Denials are typed outcomes, not provider failures.

### Exit gate

- Property tests prove no model-generated string can become a chat, id, jid,
  approval, permission, bridge op, or local command.
- Destructive actions always require chat-bound, fingerprint-bound, single-use
  approval; reply-equivalent actions follow one global policy decision in all
  paths, including slash commands and fallback models. No bypass.
- Tests prove `/tutor` and `/classify` no longer select routes from group text.
- Exit evidence is the property-test report plus zero raw-target leaks.

---

## Phase 5 — Authority-led driver

### Goal

Rewrite `RigReasoner` around one typed decision instead of a pile of local
counters and prompt repairs.

### Driver input

- `TutorObservation`
- `WorkingSet`
- typed capability view
- generated tool/action schema
- trusted local skills as bounded instruction evidence
- no raw provider JSON, PDF bytes, replacement-character garbage, or raw ids

### Driver output

- one `TutorAction` from [08 §5](08-type-and-policy-schemas.md)
- `Research` is terminal for the turn; its steps are deterministic and traced
- no fake tool results
- no self-reflection unless external ground truth exists; allowed repair emits a
  typed `Revision` event with a `ground_truth_ref`

### Removal targets after parity

- bare-ping prompt wordlist and open token matching, replaced by the typed
  perception grammar in 08 §10;
- fake `ToolResult` revision;
- recap-only string detection;
- `trusted_topic` as implied referent;
- “never claim you cannot reply/react” as capability truth source;
- `/tutor` and `/classify` prefix route selection;
- audit-string parsing for topic state;
- `[R1]` digest reparsing;
- duplicate policy copies across prompt, skills, tool catalog, and operator help.

### Exit gate

- Shadow replay on recorded observations passes every golden case with zero
  unexplained divergence.
- Heuristic count goes down; typed field count goes up.
- No new prompt sentence is the primary fix for a missing field.
- Capability answers follow 08 §8 and are validator-checked against
  `CapabilityView` and evidence refs.
- The 08:14 WAT capability answer remains untouched as an audit probe.

---

## Phase 6 — Durable trace and lifecycle observations

### Goal

Make every inbound event explainable after the fact.

### Trace record

The normative `Trace` schema, trace-id generation, 90-day retention, correlation
keys, and `Shadow | Live` mode are in [08 §11](08-type-and-policy-schemas.md). Do
not implement a looser draft.

### Rules

- Create a trace even for silence, failure, malformed model output, denial,
  unsupported events, scheduled lessons, and operator commands.
- Receipts with `job_id: 0` correlate on stored WhatsApp message id, not on that
  placeholder alone.
- Queue job id and WhatsApp message id remain distinct correlation keys.
- Trace is append-only; audit prose is generated from it.
- Shadow traces never execute side effects.

### Exit gate

- One trace per inbound sequence in replay and live observation.
- No trace requires scraping an audit string to understand what happened.
- Delivery gaps are visible without sending messages.

---

## Phase 7 — Clean cutover and legacy retirement

### Goal

Make the typed path the only path without a behavioral cliff or a permanent
fallback. ADR-0036 supersedes the five-phase flag rollout in this section.

### Order

1. Finish typed memory, actions, validator/binder, authority-led driver, and
   trace lifecycle. Until this phase's gate passes, the legacy path remains the
   live path and no new feature logic is added to it.
2. Replay every recorded scenario in the parity gate: msg 112/113 and 359/422
   referent cases, bare ping and its window limit, `/react 👍` versus
   `/react to this`, reaction/edit/revoke/receipt/media, presence, outbound
   status, approval binding, moderation approval, chat allowlisting, and
   WhatsApp-native presentation.
3. Prove the firewall: no raw chat, message, actor, JID, media byte, provider
   JSON, approval id, permission, or bridge op appears in a model-visible
   fixture, prompt snapshot, or trace projection. The 08:14 WAT capability
   answer stays untouched as an audit probe.
4. In the same change, delete the `Inbound` port/mapper, prompt-patched text
   handling, old control parser/task classifier, old capability prose
   projection, compatibility adapter, `[redesign]` flags, and every fallback
   branch. Config moves to schema v5 with one trusted `tutor_enabled` boolean.
5. `tutor_enabled = false` denies outbound side effects; it does not restore
   legacy behavior and does not permit WhatsApp chat to change the setting.
6. Run all gates and attach the replay report to the final changelog entry.
   Deployment of the cutover is a separate, explicitly authorized operator
   action; this phase does not restart, unlink, or probe the live bridge.

The kill-switch, forward-only migration rule, final deployment evidence, and
72-hour temporary disable limit are normative in
[08 §14](08-type-and-policy-schemas.md). No WhatsApp message can change the kill
switch (ADR-0036).

### Cutover constraints

- One bridge process only; no bridge restart or second session for validation.
- Never unlink and never create a second linked session for validation.
- No systemd install from this redesign.
- No test WhatsApp messages.
- If a regression appears, set `tutor_enabled = false`, preserve the trace and
  approval state, document it within 24 hours, and fix the typed structure; do
  not patch the old prompt permanently. Remove the temporary disable record
  within 72 hours unless a new ADR extends it.

### Exit gate

- All safety invariants from
  [01 — Improvement charter](01-charter.md) §Non-negotiables hold.
- No removed heuristic is needed to recover a lost typed fact.
- Replay parity is complete with zero unexplained divergence.
- Config validates only at schema v5; no `[redesign]` flags or fallback branches
  remain in code, config, or docs that describe the current design.
- Final deployment evidence is recorded in a live-proof note signed off by the
  operator after explicit authorization; validation sends no WhatsApp message.

---

## Phase 8 — Contract completion

The redesign is complete only when:

- code matches this plan, [08](08-type-and-policy-schemas.md), ADR-0033, and the
  clean-cutover amendment in ADR-0036;
- stale prompt/skill/tool-catalog copies are removed or generated from one typed
  source;
- no open deviations remain; any discovered mid-flight decision was written as a
  new ADR, pushed, and then implemented;
- validation report in [07](07-validation-and-regression.md) is attached to the
  final changelog entry.

## What we explicitly do not do

- We do not add LangGraph, AutoGen, Temporal, Restate, BAML, Instructor, or
  Outlines as dependencies to signal seriousness.
- We do not let a framework define our domain types.
- We do not "simplify" by flattening observations back into strings.
- We do not declare success because a single live answer sounds better.
- We do not go back to the patch cycle when a new phase finds a real problem.
