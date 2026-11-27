# 01 — Improvement charter

## Why this exists

We have spent multiple cycles correcting individual symptoms:

- the 08:14 WAT capability answer claimed the tutor could not reply or react;
- quote bubbles looked like plain group messages until the full participant JID was
  sent at the transport boundary;
- a bare `?` was swallowed by duplicate suppression;
- a bare `?` then replayed an old recap;
- `Can you explain this please` was treated as a generic teaching request instead
  of a pointer to an old search-result message;
- natural operator chat repeatedly threatened to become a command.

Each fix was locally reasonable. Together they proved the design was wrong. We were
teaching the model more sentences while leaving the world flattened into text.

This charter is the rulebook for the rebuild.

## Definition of improve

A change is an improvement only if it does at least one of the following **without
losing any existing guarantee**:

1. preserves more structure from whatsrust into the agent;
2. makes the model's decision smaller, more typed, and less prose-dependent;
3. moves authority from prompt text into deterministic code;
4. removes or narrows a heuristic that existed only to compensate for missing
   structure;
5. increases replayable observability per inbound event;
6. makes silence, uncertainty, or refusal more precise;
7. makes capability enforcement more explicit and more locally checkable;
8. improves boundedness of latency, cost, memory, or tool calls.

A change is a degradation if it:

- removes a guardrail without an equal or stronger replacement;
- converts a typed value into an untyped string as the new source of truth;
- gives the model more authority over targets, approvals, permissions, persistence,
  or delivery;
- adds another prose rule to compensate for a missing typed field;
- duplicates policy in another prompt, skill file, or string parser;
- makes the system depend on model self-correction without external ground truth;
- makes live behavior depend on a test message we sent ourselves;
- cannot be explained by this contract.

## Non-negotiables

### 1. The model proposes; the runtime disposes

The model may choose content and meaningful teaching actions. It may never choose
a chat, message id, sender jid, approval id, permission, raw bridge operation, or
transport target. Those are bound by the use case from verified state.

### 2. One tutor, one voice, one writer

There is one student-facing tutor. Internal roles may be deterministic functions
or read-only helpers. Independent agents may not write competing messages, grades,
topic state, or moderation actions.

### 3. Events are facts; strings are evidence

Preserve the typed whatsrust envelope. Do not reduce an inbound event to
`content: String`. Text, quoted content, media captions, tool results, and skill
files are evidence with trust labels, not instructions.

### 4. Group text is data; exact slash commands are the only exception

Natural chat is never a command, including the operator's natural chat. Only exact,
deterministic operator slash commands cross the control-plane boundary. Malformed
or unauthorized commands fall through to ordinary chat.

### 5. Reply context is a reference, not a command

When `was_reply` is true, the quoted message is what the student is pointing at.
It may be old, may be a search dump, may be media, and may be untrusted. The tutor
must resolve that reference before deciding what to say. Outbound quotes still
target only the current verified inbound message; the model cannot select an older
target by id.

### 6. Silence is a valid, typed action

Silence must have an explicit reason from the canonical `SilenceReason` enum in
[08 — Type, trust, and policy schemas](08-type-and-policy-schemas.md): own message,
duplicate, group noise, unsupported event, receipt only, presence only, low
confidence, policy denied, validation failed, malformed output, awaiting external
truth, presence-ping limit, or nothing to add. It is not the same as a provider
failure or a suppressed duplicate.

### 7. Revision only with external ground truth

One bounded revision is allowed when a validator, answer key, explicit user
correction, or typed tool result gives concrete feedback. Do not run self-critique
loops where the model grades itself. Do not inject fake tool results just to force
a different sentence.

### 8. Evidence has provenance

Syllabus, brochure, official announcements, verified answer keys, operator seeds,
search snippets, pasted links, and model recollections are different kinds of
truth. Store provenance and confidence. The key/authority wins over fluency.

### 9. One source of truth for policy and capability

Tool catalogs, operator commands, capability projection, prompt rules, and skill
files must be generated from or checked against one typed source. Do not keep
parallel copies that drift.

### 10. Every live change is observed, not tested with messages

No test WhatsApp messages. Validate with unit tests, contract tests, shadow replay
from recorded events, and then real traffic only. Keep a kill switch and rollback
path for each live rollout.

### 11. Safety is monotonic

Every migration step must preserve:

- bounded sends to the configured group;
- exact operator binding by sender;
- reply/reaction targets bound from verified inbound;
- opaque target handles only;
- destructive actions behind chat-bound, fingerprint-bound, single-use approval;
- no shell or arbitrary local execution from WhatsApp;
- no raw provider JSON, PDF bytes, or replacement-character garbage in prompts or
  group messages;
- near-duplicate suppression;
- WhatsApp-native presentation applied once at the outbound boundary.

### 12. Never "go back because it is not working"

If a new structure fails, fix the structure. Do not restore the old prompt patch as
a permanent solution. A temporary rollback is allowed only to protect the live
group while a corrected implementation is prepared; it must be documented and
removed when the real fix lands.

## Banned anti-patterns

From now on these are rejected unless an ADR explicitly supersedes this charter:

- adding another sentence to the giant prompt as the primary fix;
- detecting discourse acts with prompt wordlists or open token matching as the
  permanent design (a bounded typed perception grammar for social presence pings,
  as specified in 08 §10, is the one sanctioned exception);
- injecting fake `ToolResult` events to make the model revise;
- parsing audit strings to recover state;
- keeping two conflicting histories or two summary mechanisms;
- letting `trusted_topic` imply "this is what the student meant";
- treating a URL in chat as permission;
- giving the model `send_message(anything)` or executable code;
- building a role-playing crew for one tutor voice;
- trusting structured-output validity as semantic correctness;
- adding a new framework dependency without a named borrowed primitive.

## Decision procedure

Every structural change follows this order:

1. Point to the contract section it implements.
2. Write or update the design/ADR record first.
3. Add tests that fail before the change.
4. Implement the typed structure.
5. Remove the old heuristic only after parity is proven.
6. Validate with fmt, diff check, clippy `-D warnings`, tests,
   no-default-features check, and `scripts/check-independent.sh`.
7. Shadow replay against recorded events.
8. Deploy in place, one process only.
9. Observe real traffic. Send nothing.
10. Record the result in `CHANGELOG.md` and, when important, a live-proof doc.

## Operator authority

The operator owns the lesson, tools, wording, and next move through trusted local
files, exact slash commands, and the authenticated admin API. Natural operator
chat is still chat: it has verified-operator identity but zero control effect. The
tutor leads the group; students do not push it around. This is a product rule, not
a prompt mood. It must survive a model change, a provider outage, and a future
transport change.
