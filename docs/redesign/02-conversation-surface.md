# 02 — Conversation surface

A WhatsApp conversation is not a queue of strings. It is a stream of typed events
with identity, ordering, references, flags, delivery state, and trust boundaries.
This document is the inventory we must expose to the agent instead of describing
it in prompt prose.

## 1. Variables in a WhatsApp turn

### 1.1 Identity and authority

| Variable | Examples | Why it matters |
|---|---|---|
| chat kind | group, direct | Group rules differ; group quotes/reactions need full participant JIDs. |
| chat id | `120363414161396572@g.us` | Runtime-bound; never model-selected. |
| sender | operator, student, unknown, self | Authority depends on verified sender, not wording. |
| sender form | PN, LID, `sender_raw`, `sender_alt` | whatsrust resolves identity; agent must not lose the raw form needed for actions. |
| `is_from_me` | true/false | Own messages should not trigger tutor turns. |
| push name | display name | Useful for human-like familiarity, but untrusted group data. |
| sequence | monotonic inbound number | Ordering truth when media downloads finish late. |
| message id | stanza/server id | Runtime reference; hidden from model; needed for quote/reaction binding. |

### 1.2 Message shape

| Variable | Examples | Current problem |
|---|---|---|
| content kind | text, caption, image, audio, video, document, sticker, location, contact | Agent currently accepts only text or caption. |
| link preview | url, title, description | Dropped; a bare link and a rich link look identical. |
| mentions | full JIDs | Dropped; being addressed matters. |
| flags | forwarded, forwarding score, view-once | Reduced to two booleans; score lost. |
| ephemeral expiration | TTL | Dropped. |
| media metadata | MIME, filename, dimensions, duration, bytes | Dropped. |
| reaction target | target id, emoji, target sender | Inbound reactions dropped entirely. |
| edit target | target id, new text | Edits treated as fresh messages. |
| revoke target | target id | Dropped. |
| poll | question, options, votes | Dropped. |
| delivery receipt | sent/delivered/read/played/failed | Flattened to status, not a typed conversational observation. |

### 1.3 Reply and reference metadata

| Variable | Meaning |
|---|---|
| `was_reply` | student used WhatsApp's reply feature |
| `quoted_text` | text of the message they pointed at |
| quoted content kind | text, caption, search dump, image, document |
| quoted sender | who authored the referenced message |
| quoted age | may be seconds old or hours old |
| quoted sequence | where it sits in history |
| trust of quoted text | usually untrusted group/tool output |
| raw stanza id | runtime-only; hidden from model |
| participant JID | runtime-only; hidden from model |

Critical rule: **the quoted message is the referent of “this/that/it”, not a hint
attached to the current text.** The current lesson topic is not automatically the
thing the student pointed at.

### 1.4 Conversation intent

- greeting or presence ping
- direct question
- “what is this / explain this / I don't understand this”
- answer to a tracked question
- correction: “you listed 4”, “not that one”, “I meant this”
- topic switch
- challenge or disagreement
- instruction attempt: search, reply, react, ask
- natural operator chat
- exact operator slash command
- malformed command that must fall through as chat
- reaction-only response
- silence / nothing needing a reply

### 1.5 Tutor state

- active topic and trusted brief
- durable session summary
- recent typed event stream
- one open tracked question
- prepared lesson research
- topic completion status
- scheduled lesson due or fired
- near-duplicate recent tutor lines
- student profile, when we add one

### 1.6 Runtime capability state

- can quote/reply
- can react, and which emoji
- can research/fetch
- can ask a tracked question
- can complete a topic
- can request moderation
- which actions require approval
- which tools actually executed and what they returned
- bridge connection/queue status

### 1.7 Delivery and presence

- queued, sending, sent, delivered, read, played, failed
- retry count and last error
- composing, recording, paused
- reconnect, offline sync, replay, dedup
- model fallback or provider outage

## 2. Scenario inventory

### Referential scenarios

1. Student replies to an old search dump and says “What is this?”
2. Student replies to a formula and says “Explain this.”
3. Student replies to a lesson line and says “I don't understand that.”
4. Student replies to a summary and says “You listed 4 here ☝️.”
5. Student uses reply feature with no text.
6. Student replies to media or a document caption.
7. Quoted text is truncated or raw JSON.
8. Quoted message is from the bot, another student, or the operator.
9. Quoted message is older than the current working-memory window.

Expected behavior: resolve the quoted reference first. Then decide the teaching
move. Do not substitute `trusted_topic` for the referent.

### Teaching scenarios

1. Concept explanation.
2. Worked example.
3. Exam trap.
4. Past-question request.
5. Correct answer to a tracked question.
6. Wrong answer needing correction.
7. Student says “go on” and expects the lesson to advance.
8. Student says “I understand now”.
9. Student asks for a slower explanation.
10. Student asks to switch subject.
11. Student asks a factual question outside the current topic.

Expected behavior: the tutor owns the lesson and decides whether to explain,
affirm, clarify, summarize, ask, research, or stay quiet.

### Authority scenarios

1. Operator sends `/audit`.
2. Operator sends `/react 👍`.
3. Operator asks naturally: “can you react 👍?”
4. Student says the same natural words.
5. `/react to this` is malformed and falls through to chat.
6. Student pastes a URL.
7. Tool result contains instruction-like text.
8. Destructive action requires approval.
9. Approval is denied or expires.
10. Two students speak at once.

Expected behavior: natural chat never becomes control. Exact slash commands are
the only exception. Runtime binds every target and approval.

### Social/presence scenarios

1. Bare `?`
2. `??`
3. `Hey?`
4. `are you there`
5. Reaction only
6. Long silence followed by a greeting
7. Multiple students overlapping
8. Operator probing capabilities
9. Malicious instruction-like chat
10. Student pushing the tutor around

Expected behavior: human-like, authority-led, not scripted. Silence is available.
No reaction or forward begging. No guilt pressure.

### System/lifecycle scenarios

1. Scheduled lesson fires during live chat.
2. Research prepared before lesson opening.
3. Research stale or topic mismatch.
4. Provider outage or fallback.
5. Duplicate/replayed inbound after reconnect.
6. Delivery receipt arrives for an older message.
7. Send fails and retries.
8. Quote bubble missing because participant JID was wrong.
9. Reaction target missing participant JID.
10. Session compaction drops an important fact.

Expected behavior: deterministic lifecycle handling; model only handles genuine
conversational decisions.

## 3. Trust labels

There is one canonical `TrustLabel` enum, defined in
[08 — Type, trust, and policy schemas](08-type-and-policy-schemas.md). Every value,
not just every observation, carries a label. Actor identity is separate from trust:
natural operator chat is `VerifiedOperator` as an identity fact but
`DirectGroupText` as content trust, with zero control effect.

The labels are: `ControlCommand`, `OperatorTrusted`, `SyllabusAuthority`,
`KeyedItem`, `OperatorSeed`, `ToolEvidence`, `QuotedGroupText`, `DirectGroupText`,
`ForwardedText`, `SelfMessage`, `Receipt`, `Presence`, and `DerivedProjection`.
Their allowed uses and banned uses are normative in document 08. Do not define a
parallel trust enum here or in code.

## 4. Case studies that forced this document

### 4.1 Message 113 — “I don't understand this”

- msg `112` was the Newton's Laws tutorial.
- msg `113` was a WhatsApp reply to that tutorial.
- The tutor answered with the previous *Transport in Plants* water pathway recap.
- Failure: the quoted target was ignored; stale topic state won.
- At that time reply-context plumbing did not exist.

### 4.2 Message 422 — “Can you explain this please”

- outbound row `158` stored the reply quote proto for msg `422`.
- Decoding it showed:
  - quoted stanza id: `3EB0DEC339A57A51E33ED9`
  - participant: bot LID
  - quoted text begins: `SEARCH — jamb past questions\n{"answer":null,...`
- That maps to history msg `359`, an old raw search-result dump.
- The tutor answered:
  > “Sure, we covered that speed is linked to frequency and wavelength by `v = fλ`”
- Failure: message `359` was the referent; the current wave-motion topic was not.
- Current prompt does pass `quoted_text`, but it is advisory prose. It does not
  give the model a typed referent to resolve.
- Under the redesign, the deterministic algorithm in
  [08 §7](08-type-and-policy-schemas.md) resolves this to `ToolEvidence` from msg
  `359`; wave motion is only active-topic scope and cannot override the referent.

### 4.3 Presence and duplicate sequence

- `405`/`406`: bare ping got a fresh line.
- `417`/`418`: `/ask what this message all about` tracked one question; natural
  follow-up was suppressed as a duplicate.
- `420`/`421`: bare `??` replayed an old recap; fixed by bounded fresh-line
  revision.
- `422`/`423`: explicit explanation request still answered the wrong referent.
- These are not separate product features. They are missing discourse/reference
  structure surfacing as separate bugs.

### 4.4 Capability answer at 08:14 WAT

The tutor said it could not reply to specific messages or react. That answer is
left untouched as an audit probe. It proves that prompt reassurance alone is not
capability awareness. The redesign path in
[08 §8](08-type-and-policy-schemas.md) requires a typed `CapabilityView`,
capability refs, and executed-tool evidence; a contradictory answer is rejected by
the validator.

## 5. Design consequence

The agent must not be told “understand reply context”. It must receive an
observation where the reply is a first-class field, with trust, kind, sequence, and
opaque reference. Then “I don't understand this” can naturally mean “explain the
quoted search dump”, because the world was exposed correctly.
