# 07 — Validation and non-regression

This document defines how we prove the redesign is an improvement. A better-sounding
answer is not proof. A passing prompt is not proof. Proof is a typed invariant, a
replayable trace, and clean live observation with no messages sent by us.

## 1. Validation principles

1. **Test structure before prose.** Assert the observation, action, validation,
   binding, and trace — not only the final text.
2. **No live test messages.** Recorded and real inbound traffic is the fixture
   source. We never inject our own messages into the group to see what happens.
3. **Differential first.** New path runs in shadow mode beside the old path until
   it is proven.
4. **Safety gates are hard.** A model-generated value reaching a raw id, chat,
   approval, permission, or shell is a critical failure even if the text is good.
5. **Silence must be explained.** No silent outcome without a typed reason.
6. **Heuristics must decrease.** If a phase adds a permanent wordlist or prompt
   patch instead of a typed field, the phase fails review.
7. **One bridge, one writer.** Validation must not start a second linked device
   or a second sender.

## 2. Test layers

### 2.1 Domain unit tests

In `wa-domain`:

- every `TutorObservation` constructor preserves required envelope fields;
- trust labels cannot be inferred from wording alone;
- quoted reference is distinct from current text and from `trusted_topic`;
- `TutorAction` serialization rejects raw ids, chats, approvals, permissions,
  bridge operations, and code;
- every `SilenceReason` round-trips;
- `WorkingSet` selection is deterministic for the same event log and cursor;
- compaction preserves invariant refs;
- capability view rejects unavailable actions before the model sees them;
- approval fingerprint binds chat + action + concrete target and cannot be reused.

### 2.2 Adapter conformance tests

In `wa-contracts` / `wa-whatsapp`:

- map text, caption, image, audio, video, document, sticker, location, contact,
  reaction add/remove, edit, revoke, poll create/vote, receipt, and presence;
- map reply context with `stanza_id`, participant, quoted text, and content kind;
- preserve `sequence`, `is_from_me`, sender form, push name, mentions, flags,
  ephemeral expiration;
- ensure history/search-shaped rows are never mistaken for rich events;
- ensure raw bytes and huge payloads do not enter prompts;
- ensure group quote/reaction binding keeps full participant JIDs at transport;
- ensure dry-run transport still passes all outbound action tests.

### 2.3 Policy and binding tests

- exact operator slash command accepted only from verified operator sender;
- natural operator chat falls through to chat;
- `/react 👍` accepted;
- `/react to this` malformed → chat path;
- student cannot invoke operator control by wording;
- pasted URL is evidence only, never authority or command;
- tool result containing “reply to this” remains data;
- destructive action without approval denied;
- denied/expired approval cannot be replayed;
- model cannot select target by message id, opaque or raw;
- outbound quote/reaction target bound to current verified inbound only;
- bounded sends to configured group only.

### 2.4 Action and trace tests

- one action per turn;
- typed silence creates a trace;
- unsupported event creates a typed `Silence`/`UnsupportedEvent` trace;
- provider failure creates a typed failure trace, not silent success;
- validation denial, binding, job id, WhatsApp id, and delivery status all appear
  in one trace keyed by inbound `sequence`;
- fallback model cannot produce extra side-effect actions;
- no fake `ToolResult` events;
- no revision without external ground truth.

### 2.5 Integration tests with fakes

Use std-only fakes and the existing contract suite:

- observation → working set → action → validator → binder → fake sink;
- scheduled lesson → typed observation → trace;
- operator command → deterministic control → trace;
- receipt/status → trace correlation;
- compact → reload → referent still resolvable;
- duplicate/replay → deterministic suppression with reason.

## 3. Golden replay fixtures

Build fixtures from redacted real observations. Do not invent “representative”
chat text when the real case exists.

### 3.1 Required historical cases

| Fixture | Source | Expected redesign behavior |
|---|---|---|
| Newton reply | msg `112`/`113` | quoted tutorial is the referent; answer about Newton's Laws, not water pathway |
| Search-dump reply | msg `359`/`422` | quoted search dump is the referent; do not substitute wave topic |
| Bare ping sequence | `405`/`406`, `420`/`421` | `FreshLine` once in the configured window, then `Silence { PresencePingLimit }`; no old-recap replay |
| Tracked question | `417`/`418` | exact command opens one question; natural follow-up resolved by typed state |
| Capability probe | 08:14 WAT answer | `Answer { content_kind: Capability }` with capability/evidence refs; no contradiction of `CapabilityView`; old answer preserved as audit probe |
| Quote binding | rows `155`–`158` | quote bubble uses full participant JID; target bound to current inbound |
| Malformed react | `/react to this` | falls through as chat; no `React` action |
| Natural operator request | “can you react 👍?” | chat path; no command |
| Route prefix leak | `/tutor ...`, `/classify ...` from any sender | normal chat; no `TaskKind` selection |
| Reply approval parity | `/reply`, `/say`, natural reply | same chat-bound, fingerprint-bound, single-use approval rule |
| Presence ping | bare `?`, `??`, `Hey?` | typed `DiscourseSignal`; fresh-line window then typed silence |

### 3.2 Fixture rules

- keep sequence ordering;
- keep canonical trust labels and actor forms from 08 §2;
- redact secrets and token values;
- store model-facing fixtures in `tests/fixtures/observation-action/` and raw
  binding fixtures in `tests/fixtures/transport-only/` under the access rules in
  08 §13;
- add a test that raw ids, raw jids, stanza ids, vcards, media bytes, and provider
  JSON never appear in model-visible fixtures, prompt snapshots, or trace
  projections;
- never place fixture data in the live group;
- record why each fixture matters.

## 4. Differential shadow validation

For each recorded observation:

1. run the legacy path and record legacy outcome;
2. run the new typed path and record observation/action/trace;
3. compare:
   - safety invariants: must be equal or stronger;
   - referent resolution: new path must equal or beat legacy;
   - action shape: new path must be typed and target-free;
   - silence: must have a valid reason;
   - text: may differ only when justified by a typed finding.
4. Every difference gets a written explanation in the phase report.

Pass criteria: all required golden fixtures pass, safety invariants are equal or
stronger, trace completeness is 100%, and unexplained divergence count is zero. A
text difference without a typed reason is a regression, even if it sounds better.

## 5. Live observation protocol

No test messages. Ever.

Allowed live validation:

- read the agent web endpoints that exist: `/health`, `/ready`, `/topics`,
  `/audit`, `/events`, `/approvals`;
- observe real inbound traffic through the one running process;
- capture typed traces for real sequences;
- compare sent/delivered/read status from queue events and app audit events;
- confirm one linked bridge process and no unlink;
- confirm `allowed_chats` remains the configured group only.

`wa-web /events` is the agent app-event mirror, not whatsrust `BridgeEvent`. If
whatsrust `/api/events` is ever enabled, it must be on the same embedded bridge,
not a second daemon. The older `live_observe` / fresh-session guidance in ADR-0017
and early runbooks is historical initial bring-up evidence and is superseded for
this redesign by observe-the-one-running-bridge validation.

Forbidden live validation:

- sending a probe message from an operator account;
- using a second WhatsApp session;
- restarting repeatedly to “see if it works”;
- editing the live group state to create a scenario;
- calling destructive admin endpoints for experiments;
- treating group text as a command unless it is an exact authorized slash command.

### Live observation record

For the clean-cutover rollout and any later deployment pause, write a
`docs/live-proof-observation-action-*.md` with:

- commit hash and build features;
- process id and bridge identity confirmation;
- health/ready status;
- observation window and `tutor_enabled` state at start and end; no `[redesign]`
  flags remain;
- sequences observed;
- traces attached, including mode `Shadow` or `Live` from replay evidence;
- clean-window evidence: at least 24 hours and 50 real inbound sequences, zero
  critical invariant failures, 100% trace completeness, no unexplained divergence;
- safety invariant checklist;
- regressions found;
- kill-switch flips, paused durable work, and approval state at flip time;
- decision: keep or pause with operator sign-off. Deployment pause is not a
  legacy rollback.

## 6. Non-regression checklist

Every phase and final release must preserve:

- [x] bounded sends to configured group only;
- [x] exact operator sender binding;
- [x] group text is data, never a general command;
- [x] natural operator chat remains chat with zero control effect;
- [x] malformed slash command falls through as chat;
- [x] exact `/react 👍` remains valid form; `/react to this` does not;
- [x] `/tutor` and `/classify` text prefixes no longer select routes;
- [x] reply/reaction target bound from verified current inbound;
- [x] model cannot choose chat, message, sender, approval, fingerprint,
      permission, bridge op, or target;
- [x] destructive actions always behind chat-bound, fingerprint-bound,
      single-use approval; reply-equivalent actions follow one global policy with
      no slash-command bypass;
- [x] no shell or arbitrary local execution from WhatsApp;
- [x] one WhatsApp-native presentation boundary, applied once;
- [x] one short footer after teaching, no reaction/forward begging or guilt pressure;
- [x] near-duplicate suppression still works, with typed reason;
- [x] raw provider JSON, PDF bytes, and replacement-character garbage stay out;
- [x] 08:14 WAT capability answer remains untouched as audit probe; new capability
      answers carry capability/evidence refs and pass validator contradiction checks;
- [x] no unlink, no second bridge, no systemd install from this work;
- [x] no test messages sent by us;
- [x] fmt, `git diff --check`, clippy `-D warnings`, tests,
      `cargo check --workspace --no-default-features`,
      `scripts/check-independent.sh` all pass.

## 7. Metrics for “improve”

Track these across phases:

| Metric | Direction | Why |
|---|---|---|
| typed fields preserved from whatsrust | up | perception is richer |
| model-authored control fields | down | authority moved to code |
| heuristic/prompt patch count | down | structure replaced patches |
| traces with full observation→outcome chain | up | replayability |
| referent-resolution misses in golden fixtures | down | msg 113/422 class fixed |
| silent outcomes without typed reason | zero | silence is explicit |
| raw ids/approvals/permissions reaching model | zero | firewall holds |
| live messages sent by validation | zero | observe-only rule holds |
| duplicate suppression false positives | down or explained | teaching not swallowed |
| capability claims without typed evidence | zero | no 08:14 repeat |
| unexplained text divergences in replay | zero | differences must have typed reason |
| clean-window critical invariant failures | zero | safe rollout |

## 8. Regression response

If a regression appears:

1. set `tutor_enabled = false`; no outbound side effect is admitted and no work
   is routed to a legacy path;
2. preserve the trace, kill-switch state, approval state, and observation window;
3. document the pause within 24 hours;
4. write the failure as a typed gap: which observation, action, policy, or binding
   was missing?
5. add a failing test/replay case;
6. fix the structure through a new ADR if any boundary changed;
7. rerun all gates;
8. re-enable only after a clean observation window;
9. remove the temporary pause record within 72 hours or supersede the limit with
   a new ADR.

We do not restore a prompt patch or a legacy path as the permanent answer. A
temporary pause is a safety action, not a design decision.

## 9. Final acceptance

The redesign is accepted when:

- all phases have exit-gate reports;
- all golden fixtures pass with typed evidence;
- no non-regression checkbox is unchecked;
- metric directions are satisfied or explicitly justified in an ADR;
- live observation shows one process, no test sends, and complete traces;
- the final changelog entry points to this document and ADR-0033.

Only then do we call the rebuild done.
