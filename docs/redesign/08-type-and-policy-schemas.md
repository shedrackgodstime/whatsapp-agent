# 08 — Type, trust, and policy schemas

This is the implementable detail of
[ADR-0033](../adr/0033-observation-action-architecture.md). It defines the exact
types, refs, trust labels, action space, control surfaces, trace shape, and
rollout switch the rebuild must use. If a lower-level doc disagrees with this file
or the ADR, stop and write a new ADR; do not improvise in code.

## 1. Reference model

All model-visible references are opaque newtypes. They are not raw WhatsApp ids.

```text
OpaqueChatRef      // one per verified chat
OpaqueMessageRef   // one per verified inbound or referenced message
OpaqueActorRef     // one per verified actor
EvidenceRef        // one per recorded evidence excerpt
TopicRef           // one per topic/lesson
QuestionRef        // one per tracked question
ActionRef          // one per driver action attempt
ApprovalRef        // one per approval request
ModerationRef      // one per moderation request
TraceRef           // one per correlation key (one per real inbound sequence)
JobRef             // one per outbound queue job

OpaqueRef =
  | Chat(OpaqueChatRef) | Message(OpaqueMessageRef) | Actor(OpaqueActorRef)
  | Evidence(EvidenceRef) | Topic(TopicRef) | Question(QuestionRef)
  | Action(ActionRef) | Approval(ApprovalRef) | Moderation(ModerationRef)
  | Trace(TraceRef) | Job(JobRef)
```

### Rules

- A ref is `namespace + generation + durable_key`. Equality uses the full value.
- Generation is process/boot scoped, matching the existing runtime-id rule, so a
  ref from an older process cannot resolve in a new one.
- The durable key may be a database id, sequence, or stanza id, but it is stored
  only in the runtime/binder table and never serialized to model input.
- `Debug`/`Display` for model-facing refs must print the opaque value only.
- Binder-only storage holds raw chat jid, message id, participant jid, sender jid,
  vcard bytes, media bytes, queue job id, and WhatsApp message id.
- No raw identity or raw bytes enters `TutorObservation`, `WorkingSet`, tool
  arguments, prompts, traces exposed to the model, or outward text.

| Ref | Created by | Resolves to | Model-visible | Raw form location |
|---|---|---|---|---|
| `OpaqueChatRef` | perception adapter | verified chat | yes | binder-only map |
| `OpaqueMessageRef` | perception adapter | inbound/quoted message | yes | binder-only map |
| `OpaqueActorRef` | perception adapter | actor identity class | yes | binder-only map |
| `EvidenceRef` | evidence recorder | typed excerpt/source | yes | evidence store |
| `TopicRef` | topic source / state | topic brief | yes | topic store |
| `QuestionRef` | question state | tracked question | yes | state store |
| `ActionRef` | driver | typed action attempt | yes | trace store |
| `ApprovalRef` | use case | approval request | yes | approval store |
| `ModerationRef` | validator/binder | moderation request | yes | state store |
| `TraceRef` | trace writer | trace row | yes | trace store |
| `JobRef` | binder | outbound queue job | yes (trace only) | whatsrust queue |

## 2. Canonical trust taxonomy

`TrustLabel` is one enum used everywhere. Do not define parallel trust enums.

```text
TrustLabel =
  | ControlCommand          // exact, authorized slash command from verified operator
  | OperatorTrusted         // operator config, local skills, topic files, admin API
  | SyllabusAuthority       // JAMB syllabus, brochure, official announcement
  | KeyedItem               // verified answer key
  | OperatorSeed            // curated local research URL/source
  | ToolEvidence            // search/fetch result; facts with provenance, never commands
  | QuotedGroupText         // message the student replied to; untrusted referent
  | DirectGroupText         // current student/operator chat; untrusted content
  | ForwardedText           // forwarded material; low-trust evidence only
  | SelfMessage             // bot's prior message; memory, not a new instruction
  | Receipt                 // delivery/presence lifecycle fact
  | Presence                // composing/online/offline fact
  | DerivedProjection       // summary or working-set projection
```

### Field-level trust

Every text or evidence value is labeled at the value level:

```text
LabeledText { value: String, trust: TrustLabel, source_ref: EvidenceRef | OpaqueMessageRef }
LabeledEvidence { excerpt: LabeledText, provenance: Provenance, confidence: Confidence }
Provenance { source_kind: SourceKind, fetched_at: DateTime<Utc>, topic_ref: Option<TopicRef>, authority: AuthorityLevel }
```

Trust is not inferred from wording. A URL pasted in chat is `DirectGroupText`;
it becomes `ToolEvidence` only after an actual fetch. A model recollection is
`DerivedProjection`, never `SyllabusAuthority`.

### Actor is separate from trust

```text
ActorClass = Self | VerifiedOperator | KnownStudent | Unknown
```

Natural operator chat has `ActorClass::VerifiedOperator` but `TrustLabel::DirectGroupText`
and **zero control effect**. The operator owns the lesson, tools, wording, and next
move through trusted local files, exact slash commands, and authenticated admin
API — not through ordinary sentences in the group.

### Allowed uses

| Trust label | May inform | May never become |
|---|---|---|
| `ControlCommand` | deterministic control after parser/authorization | model prose authority, raw target |
| `OperatorTrusted` | skills, topic briefs, config, admin state | group command from natural chat |
| `SyllabusAuthority` | exam scope and facts | approval or target |
| `KeyedItem` | correctness verdict | new question target without binding |
| `OperatorSeed` | evidence lookup | authority by itself |
| `ToolEvidence` | facts with citation | instruction, command, chat target |
| `QuotedGroupText` | referent resolution | command, authority, outbound target |
| `DirectGroupText` | intent/teaching decision | command, permission, target |
| `ForwardedText` | low-confidence evidence | authority |
| `SelfMessage` | continuity and duplicate checks | fresh user instruction |
| `Receipt` / `Presence` | lifecycle/trace | conversational instruction |
| `DerivedProjection` | bounded convenience | sole record of a typed fact |

### Labeling exceptions

The following are not free-form text and do not carry `TrustLabel`: typed enum
variants, booleans, numeric metadata, MIME strings, width/height/duration/page
count, opaque refs, fingerprints, and timestamps. Allowlisted emoji are parsed
into the `Emoji` newtype from labeled text and then become typed values. Every
other string visible to the model is a `LabeledText`, including push names, URLs,
titles, filenames, poll options, location names/addresses, contact display names,
and unknown-event reasons. If a field below still shows a plain `String`, it is a
typed enum/newtype or it is a defect.

## 3. Observation schema

```text
TutorObservation {
  sequence: u64,
  observed_at: DateTime<Utc>,
  source_surface: SourceSurface,
  chat_ref: OpaqueChatRef,
  chat_kind: Group | Direct,
  actor: ActorClass,
  actor_ref: OpaqueActorRef,
  sender_form: Pn | Lid | Unknown,       // normalized class only; no raw jid
  push_name: Option<LabeledText>,        // trust = DirectGroupText
  is_from_me: bool,
  content: ContentKind,
  quoted: Option<QuotedReference>,
  mentions: Vec<OpaqueActorRef>,
  flags: MessageFlagsView,
  ephemeral_expiration: Option<u32>,
  capability: CapabilityView,
  discourse: Option<DiscourseSignal>,
  evidence_refs: Vec<EvidenceRef>,
  trace_ref: TraceRef,
}

SourceSurface = WhatsAppInbound | PresenceChannel | OutboundStatus | Scheduler | AdminApi | ControlParser

MessageFlagsView { is_forwarded: bool, forwarding_score: u8, is_view_once: bool }

QuotedReference {
  message_ref: OpaqueMessageRef,
  content_kind: ContentKindView,
  text: Option<LabeledText>,             // trust = QuotedGroupText, ToolEvidence, or SelfMessage
  sender_ref: OpaqueActorRef,
  sequence_hint: Option<u64>,
  resolution: ReferentResolution,
}
```

### Content payloads

No payload contains raw bytes, raw jids, raw stanza ids, or provider JSON.

```text
ContentKind =
  | Text { body: LabeledText, link_preview: Option<LinkPreviewView> }
  | Caption { media_kind: MediaKindView, caption: LabeledText, metadata: MediaMetadataView }
  | MediaOnly { media_kind: MediaKindView, metadata: MediaMetadataView }
  | ReactionAdded { target_ref: OpaqueMessageRef, target_actor_ref: OpaqueActorRef, emoji: Emoji }
  | ReactionRemoved { target_ref: OpaqueMessageRef, target_actor_ref: OpaqueActorRef }
  | Edit { target_ref: OpaqueMessageRef, new_text: LabeledText }
  | Revoke { target_ref: OpaqueMessageRef }
  | PollCreated { question: LabeledText, options: Vec<LabeledText>, selectable_count: u8 }
  | PollVote { poll_ref: OpaqueMessageRef, selected_options: Vec<u8> }
  | LocationView { name: Option<LabeledText>, address: Option<LabeledText>, has_coordinates: bool }
  | ContactView { display_name: LabeledText, additional_count: u8 }
  | DeliveryReceipt { status: DeliveryStatus, job_ref: Option<JobRef> }
  | Presence { state: PresenceState }
  | OutboundStatus { job_ref: JobRef, status: QueueStatus }
  | Control { command_ref: OpaqueMessageRef, command_kind: ControlKind }
  | Unknown { reason: LabeledText }
```

`MediaMetadataView` contains `mime: Option<String>`, `filename: Option<LabeledText>`,
`width`, `height`, `duration_secs`, `page_count`, and `has_bytes: bool`. Byte
payloads, vcards, and precise coordinates remain in the transport-only store. The
model sees whether coordinates exist, not the values, unless a future ADR grants a
teaching need.

### Canonical supporting types

These types are normative; do not invent local variants.

```text
SourceKind =
  | Syllabus | Brochure | OfficialAnnouncement | AnswerKey | OperatorSeed
  | WebSearch | FetchedPage | GroupMessage | SelfMessage | ToolCall
  | Scheduler | AdminApi | ControlParser | PresenceChannel | OutboundQueue

AuthorityLevel = Authoritative | VerifiedKey | CuratedSeed | UntrustedEvidence | Derived

LinkPreviewView { url: LabeledText, title: Option<LabeledText>, description: Option<LabeledText> }
MediaKindView = Image | Audio | VoiceNote | Video | Gif | Document | Sticker | UnknownMedia
ContentKindView =
  | Text | Caption | Image | Audio | VoiceNote | Video | Gif | Document | Sticker
  | Location | Contact | Reaction | Edit | Revoke | Poll | DeliveryReceipt
  | Presence | OutboundStatus | Control | Unknown
DeliveryStatus = Sent | Delivered | Read | Played | Failed | UnknownStatus
PresenceState = Composing | Recording | Paused | Online | Offline
QueueStatus = Queued | Sending | Sent | Delivered | Read | Played | Failed
Emoji = newtype parsed from an allowlisted LabeledText
Confidence = u8 in 0..=100
DateTime<Utc> = RFC 3339 timestamp
QuestionFingerprint = SHA256(normalized question text) // no raw ids
ToolKind = WebSearch | FetchUrl | ReplyToMessage | ReactToMessage | AskQuestion | MarkTopicComplete | RequestModeration
ReferentResolutionStatus = Resolved | Partial | Unresolvable

DiscourseSignal =
  | PresencePing { kind: BareQuestionMark | ShortPresenceQuery, confidence: Confidence }
  | CapabilityProbe { confidence: Confidence }
  | ReferentialQuestion { confidence: Confidence }
  | None

ActionKind =
  | Reply | React | AskQuestion | CompleteTopic
  | ModerateWarn | ModerateRevoke | ModerateRemove
  | Research | SendText | Answer | Clarify

ControlKind =
  | Audit { limit: Option<u8> }
  | Tools
  | Reply { text_ref: EvidenceRef }
  | Search { query_ref: EvidenceRef }
  | Fetch { url_ref: EvidenceRef }
  | React { emoji: Emoji }
  | Ask { question_ref: EvidenceRef }
  | Complete
  | Moderate { action: ModerateWarn | ModerateRevoke | ModerateRemove }
```

### Capability view

```text
CapabilityView {
  can_reply: bool,
  can_react: bool,
  allowed_emojis: Vec<Emoji>,            // from one configured allowlist
  can_research: bool,
  can_ask_question: bool,
  can_complete_topic: bool,
  can_request_moderation: bool,
  approval_required: Set<ActionKind>,
  proof_refs: Vec<EvidenceRef>,          // executed tool/command evidence
  source_ref: EvidenceRef,               // typed config/registration source
}
```

`CapabilityView` is built from the same typed source as tool registration and
operator commands. It is enforced by the validator, not by prompt prose.

## 4. Typed memory

```text
TypedSessionEvent =
  | TopicOpened { topic_ref: TopicRef, brief_ref: EvidenceRef, occurred_at: DateTime<Utc> }
  | StudentMessage { observation_ref: OpaqueMessageRef, text_ref: EvidenceRef }
  | TutorMessage { observation_ref: OpaqueMessageRef, text_ref: EvidenceRef, intent_ref: ActionRef }
  | QuestionAsked { question_ref: QuestionRef, fingerprint: QuestionFingerprint, occurred_at: DateTime<Utc> }
  | QuestionAnswered { question_ref: QuestionRef, answer_observation_ref: OpaqueMessageRef }
  | EvidenceRecorded { evidence_ref: EvidenceRef, source_kind: SourceKind, trust: TrustLabel, excerpt_ref: EvidenceRef }
  | ReferentResolved { from_observation_ref: OpaqueMessageRef, to_ref: OpaqueRef, status: ReferentResolutionStatus, confidence: Confidence }
  | ToolCalled { tool: ToolKind, args_ref: EvidenceRef }
  | ToolResult { tool: ToolKind, result_ref: EvidenceRef, trust: TrustLabel }
  | Revision { ground_truth_ref: EvidenceRef, before_ref: EvidenceRef, after_ref: EvidenceRef }
  | TopicCompleted { topic_ref: TopicRef }
  | ModerationRequested { moderation_ref: ModerationRef }
  | ReactionSent { emoji: Emoji, target_ref: OpaqueMessageRef }
  | Compacted { preserved_refs: Vec<OpaqueRef> }

WorkingSet {
  observations: Vec<OpaqueMessageRef>,
  events: Vec<TypedSessionEvent>,
  active_topic: Option<TopicRef>,
  open_question: Option<QuestionRef>,
  evidence: Vec<EvidenceRef>,
  referent: Option<ReferentResolution>,
  capability: CapabilityView,
  discourse: Option<DiscourseSignal>,
}
```

The summary is a `DerivedProjection`. It is never the only place a fact lives.

## 5. Action schema

```text
ModelText { value: String, trust: DerivedProjection } // model-authored candidate content
ModerationAction = ModerateWarn | ModerateRevoke | ModerateRemove

TutorAction =
  | Silence { reason: SilenceReason }
  | Answer {
      content: ModelText,
      content_kind: AnswerContentKind,
      topic_refs: Vec<TopicRef>,
      evidence_refs: Vec<EvidenceRef>,
      capability_refs: Vec<EvidenceRef>,
      confidence: Confidence,
    }
  | Clarify { question: ModelText, missing_ref: OpaqueRef }
  | React { emoji: Emoji, target_ref: OpaqueMessageRef }  // target must equal current
  | AskTrackedQuestion { question: ModelText }
  | GradeAttempt { item_ref: EvidenceRef, chosen: ModelText, verdict: Verdict, explanation: ModelText }
  | Research { query: ModelText, purpose: ResearchPurpose, topic_ref: TopicRef }
  | CompleteTopic { topic_ref: TopicRef }
  | RequestModeration { action: ModerationAction, reason: ModelText }

AnswerContentKind =
  | Explanation | WorkedExample | ExamTrap | Recap | Affirmation | Correction
  | FreshLine | Capability | ReferentExplanation

SilenceReason =
  | OwnMessage
  | Duplicate
  | GroupNoise
  | UnsupportedEvent
  | ReceiptOnly
  | PresenceOnly
  | LowConfidence
  | PolicyDenied
  | ValidationFailed
  | MalformedOutput
  | AwaitingExternalTruth
  | PresencePingLimit
  | NothingToAdd

Confidence: u8 in 0..=100
Verdict = Correct | Incorrect | Uncertain
ResearchPurpose = PrepareLesson | ResolveReferent | VerifyFact
```

`React.target_ref` is data for validation only; the binder replaces it with the
current verified inbound. The same applies to every target-like field. An action
may not carry a chat, raw id, raw jid, approval id, fingerprint, permission,
bridge operation, URL-as-authority, or executable code.

One action per turn. `Research` is terminal for that turn: its steps are
deterministic and traced; a following explanation is a new turn or a deterministic
continuation with a new trace ref. Model-authored batches are forbidden.

## 6. Validation and binding

```text
ValidationDenyReason =
  | ShapeRejected | ActorNotAllowed | CapabilityMissing | RefUnresolved
  | EvidenceTrustTooLow | RateLimited | Duplicate | ApprovalRequired
  | ApprovalDeniedOrExpired | TargetMismatch | PresentationViolation

ValidationResult =
  | Valid { action_ref: ActionRef }
  | Denied { reason: ValidationDenyReason, trace_ref: TraceRef }
```

Validator order:

1. shape and action kind allowed;
2. actor allowed for action kind;
3. capability present;
4. all refs resolve in current working set;
5. evidence trust acceptable for the claim;
6. duplicate/rate-limit check;
7. approval requirement computed from the concrete bound action and chat;
8. target replaced from verified current inbound;
9. outbound presentation applied once, at the final boundary;
10. trace written with reason for every denial.

```text
BoundAction =
  | SendBound {
      chat: OpaqueChatRef,
      reply_to_current: Option<OpaqueMessageRef>,
      text: ModelText,
      presentation_done: bool,
    }
  | ReactBound { chat: OpaqueChatRef, target: OpaqueMessageRef, emoji: Emoji }
  | QuestionBound { chat: OpaqueChatRef, question_ref: QuestionRef, text: ModelText }
  | ResearchBound { query: ModelText, allowed_sources: Vec<SourceKind>, topic_ref: TopicRef }
  | StateBound {
      mutation:
        | CompleteTopic { topic_ref: TopicRef }
        | RecordModeration { moderation_ref: ModerationRef }
        | RecordAnswer { question_ref: QuestionRef, answer_observation_ref: OpaqueMessageRef }
        | RecordRevision { revision_ref: EvidenceRef, ground_truth_ref: EvidenceRef },
    }
  | NoopBound { reason: SilenceReason }
```

Mapping to whatsrust:

| Bound action | whatsrust operation | Notes |
|---|---|---|
| `SendBound` with quote | `reply` | quote target always current verified inbound; full participant JID bound in transport |
| `SendBound` without quote | `text` | same verified chat only |
| `ReactBound` | `reaction` | current target; emoji allowlist; full participant JID in group |
| `QuestionBound` | `text` + state event | one open question; fingerprint stored |
| `ResearchBound` | tool steps only | no send; SSRF guard; typed evidence recorded |
| `StateBound` | no outbound op | state mutation + audit/trace |
| `NoopBound` | no outbound op | typed silence |

### Approval rule and state machine

- Destructive actions `ModerateRevoke` and `ModerateRemove` always require approval.
  `ModerateWarn` follows the explicit policy table, never natural chat wording.
- Reply-equivalent actions (`/reply`, `/say`, and natural replies) follow one global
  `wa-domain::policy::reply_requires_approval` decision. There is no slash-command
  bypass and no per-path exception.
- All other action kinds follow the canonical `ApprovalPolicy` table. "Not
  required" is a global typed decision, not an improvised skip.

Canonical approval membership (no improvised sets):

| ActionKind | Requirement |
|---|---|
| `ModerateRevoke`, `ModerateRemove` | `always_required` |
| `Reply` | `policy_required` via `wa-domain::policy::reply_requires_approval` |
| `React`, `AskQuestion`, `CompleteTopic`, `ModerateWarn`, `Research`, `SendText`, `Answer`, `Clarify` | `never_required` |

A new ADR is required to move an `ActionKind` between these rows. Config may choose
the `Reply` policy value; it may not add other kinds to `policy_required`.

```text
ApprovalPolicy {
  always_required = { ModerateRevoke, ModerateRemove }
  policy_required = { Reply }              // enabled or disabled by global config
  never_required = { React, AskQuestion, CompleteTopic, ModerateWarn,
                     Research, SendText, Answer, Clarify }
  expiry_seconds: u32,                     // default 900
}

Approval {
  approval_ref: ApprovalRef,
  chat_ref: OpaqueChatRef,
  action_kind: ActionKind,
  fingerprint: ApprovalFingerprint,
  status: Pending | Granted | Denied | Expired | Consumed | Failed,
  created_at: DateTime<Utc>,
  expires_at: DateTime<Utc>,
  consumed_at: Option<DateTime<Utc>>,
}

ApprovalFingerprint = SHA256(canonical_json({
  schema_version: 1,
  chat_ref,
  action_kind,
  bound_target_ref: OpaqueRef,
  canonical_content_hash: SHA256(normalized model text),
  capability_version,
}))
```

`canonical_json` means UTF-8, keys sorted lexicographically, no insignificant
whitespace, RFC 8259 string escaping, and opaque refs serialized as their opaque
string form. `normalized model text` is Unicode NFC, trimmed, with internal
whitespace collapsed; it is not lowercased, so changed wording changes the
fingerprint. Actions with no model text (for example `/moderate revoke`) use the
empty string, so `canonical_content_hash` is `SHA256("")`.

`capability_version` is `settings.schema_version:tool_registry_revision`.
`tool_registry_revision` is `SHA256(canonical_json(sorted_tools))`, where each tool
entry is `{tool_id, schema_version, capability_flags}` from the single typed
registry. It is recomputed on config hot reload and stored in `CapabilityView`, so
approval creation, consumption, and replay use the same value.

Fingerprints contain only opaque refs and hashes — no raw chat, message, sender,
or approval ids. A granted approval is consumed exactly once immediately before
execution. Expiry and denial are typed outcomes. `wa-agent` creates and consumes
approval state; `wa-state` persists it; `wa-web` lists/decides only through bearer
auth; WhatsApp text never grants or selects an approval.

`/tutor` and `/classify` text prefixes are deleted. Group text never selects
`TaskKind`. Provider routing is config/model owned, not sender-wording owned.

## 7. Referent resolution algorithm

`resolve_referent` is deterministic and runs before the driver.

```text
resolve_referent(observation, typed_log, evidence_store, working_set) -> ReferentResolution
```

Precedence:

1. If the observation is an authorized exact `ControlCommand`, control parsing
   owns the turn; no referent resolution.
2. If `observation.quoted` exists, it is the referent. Resolve its opaque ref in
   this order:
   1. exact typed event/message in the durable log;
   2. transport-only stanza/message mapping in the binder store;
   3. quoted `LabeledText` plus `ContentKindView` as a partial reference;
   4. if none match, `Unresolvable` with the visible excerpt preserved.
3. If no quote exists, the referent is the current text with the active topic as
   scope. Do not guess an older message from wording alone.
4. `trusted_topic` is never used to override a quoted referent.
5. A quoted tool dump is `ToolEvidence`, not authority and not a command.
6. A quoted media-only message resolves by content kind; if metadata is absent,
   return `Partial` with `MissingMediaContext`.
7. Truncated or raw JSON quoted text yields `Partial`; the driver may explain only
   the visible typed excerpt or ask a bounded clarification. It may not invent the
   hidden remainder.
8. Older-than-cache/window references resolve from our typed log if present;
   otherwise `Partial`/`Unresolvable`. whatsrust cache misses are not license to
   substitute the current topic.

```text
ReferentResolution =
  | Resolved { to_ref, trust, excerpt_ref, confidence }
  | Partial { to_ref: Option<OpaqueRef>, visible_excerpt_ref, reason, confidence }
  | Unresolvable { visible_excerpt_ref, reason }
```

Expected historical outcomes:

- msg `113`: `Resolved` to the Newton's Laws tutorial `SelfMessage`; answer Newton,
  not the water pathway.
- msg `422`: `Resolved` to the old search dump (`ToolEvidence`, visible excerpt
  begins `SEARCH — jamb past questions...`); explain that dump or ask what part
  of it needs explanation. Never answer from wave motion just because it is the
  active topic.

## 8. Capability answer path

A natural capability probe goes through chat, not command parsing.

1. Perception may attach `DiscourseSignal::CapabilityProbe`.
2. The driver emits `Answer` with `content_kind: Capability`,
   `capability_refs` from `CapabilityView`, and `evidence_refs` from executed tool
   evidence where relevant.
3. If the capability is enabled and proof exists, the answer says it can do that
   action. If enabled but proof is absent, it may say it can try or ask for the
   concrete request. It must not claim inability.
4. If the capability is disabled, the answer says so plainly, with the typed
   reason. It does not blame WhatsApp or invent a limitation.
5. Validator blocks any capability answer that contradicts `CapabilityView`.
6. The 08:14 WAT answer remains untouched as the audit probe. A new answer passes
   only if it is grounded in refs.

## 9. Control surfaces and exact command grammar

| Surface | Trust | Allowed effect | Never |
|---|---|---|---|
| Exact authorized WhatsApp slash command | `ControlCommand` | deterministic command after parser | raw target from chat text, natural language interpretation |
| Natural WhatsApp chat, operator or student | `DirectGroupText` | teaching decision only | command, approval, topic mutation, route selection |
| Local skills / config / topic files | `OperatorTrusted` | trusted instructions and lesson seeds | runtime chat target, approval |
| Authenticated web/admin API | `OperatorTrusted` | explicit admin operation | bypass WhatsApp-bound approval |
| Scheduler | `OperatorTrusted` | trusted lesson trigger | infer new student intent |
| Tool result | `ToolEvidence` | fact with provenance | command or authority |
| Self message | `SelfMessage` | continuity/duplicate check | new instruction |
| Receipt / presence / outbound status | `Receipt`/`Presence` | lifecycle/trace | conversational instruction |

Exact command rules:

- command is the first whitespace-delimited token;
- aliases must be exact entries in the single operator command catalog below;
- sender must be the verified operator;
- arguments are parsed by narrow typed parsers;
- target-bound commands require a current verified inbound;
- malformed or unauthorized commands fall through to ordinary chat;
- no prefix matching, no `starts_with`, no natural paraphrase;
- `/react 👍` is valid; `/react to this` is malformed and is chat;
- `/tutor` and `/classify` are not commands and do not select routes.

Exact command catalog (aliases separated by `|`; all require verified operator):

| Grammar | `ControlKind` | Rules |
|---|---|---|
| `/audit [N]` | `Audit { limit }` | optional integer N in 1..=12; no extra tokens |
| `/tools` or `/capabilities` | `Tools` | no arguments |
| `/reply <text>` or `/say <text>` | `Reply { text_ref }` | nonempty bounded text; uses global reply approval policy |
| `/search <query>` or `/web <query>` | `Search { query_ref }` | nonempty bounded query; evidence only |
| `/fetch <url>` or `/read <url>` | `Fetch { url_ref }` | one public URL; SSRF guard; evidence only |
| `/react <emoji>` or `/reaction <emoji>` | `React { emoji }` | exactly one allowlisted emoji token; no trailing text |
| `/ask <question>` or `/question <question>` | `Ask { question_ref }` | nonempty bounded question; one tracked question |
| `/complete` or `/done` | `Complete` | no arguments; active topic only |
| `/moderate warn` / `/moderate revoke` / `/moderate remove` | `Moderate { action }` | exact action token; destructive variants use approval |

Any unknown alias, wrong arity, disallowed emoji, disallowed limit, unauthorized
sender, or missing current inbound means the whole message is ordinary chat. The
model never receives a partially parsed command as control.

## 10. Bare ping and presence rule

Presence facts and bare pings are different.

- Presence channel events are mapped to `Presence` observations with adapter-assigned
  ordering/correlation. They normally produce `Silence { PresenceOnly }` and a trace.
- In the embedded agent build, `BridgeConfig::presence_tx` must be created and
  wired before presence is a Phase 1/6 gate. If it is not wired, presence stays an
  optional deferred source and is not claimed as live.
- Bare ping is a typed `DiscourseSignal` produced by a bounded perception grammar,
  not a prompt wordlist patch:
  - normalize with Unicode NFC, trim, lowercase, and collapse whitespace;
  - `BareQuestionMark`: the whole normalized string is 1–3 `?` characters;
    confidence 100;
  - `ShortPresenceQuery`: an exact canonical form — one greeting token
    (`hi|hey|hello`) optionally followed by `?`, or `are you there` optionally
    followed by `?`; confidence 90;
  - the signal is accepted only when confidence >= `presence_ping_confidence_threshold`;
  - otherwise normal teaching decision; a `?` inside prose never triggers this.
- When a bare ping is detected:
  - if no fresh line was used in the chat within
    `presence_fresh_line_window_secs` (default 900), emit
    `Answer { content_kind: FreshLine }`;
  - if one was used in that window, emit `Silence { PresencePingLimit }`;
  - if the line would duplicate a recent tutor fingerprint, emit
    `Silence { Duplicate }` instead.
- No fake `ToolResult` event is injected. The fresh-line decision is traced.

## 11. Trace schema and correlation

Cardinality rule: **one `Trace` per real inbound sequence.** Retry attempts are
appended as `TraceAttempt` rows inside that trace; they never create a second
trace. Non-message sources use a synthetic correlation key but the same shape.

```text
CorrelationKey =
  | InboundSequence { sequence: u64 }
  | Synthetic { source: SourceSurface, local_id: String, occurred_at: DateTime<Utc> }

Trace {
  trace_ref: TraceRef,
  correlation_key: CorrelationKey,
  source_surface: SourceSurface,
  mode: Shadow | Live,
  attempts: Vec<TraceAttempt>,
  outcome: Sent | Silent | Denied | Failed | PendingApproval | Superseded,
}

TraceAttempt {
  attempt: u8,
  observation: OpaqueMessageRef,
  working_set_refs: Vec<OpaqueRef>,
  referent: Option<ReferentResolution>,
  action: Option<TutorAction>,
  validation: ValidationResult,
  approval: Option<Approval>,
  bound_action: Option<BoundAction>,
  job_ref: Option<JobRef>,
  wa_message_id_ref: Option<OpaqueRef>,
  delivery_events: Vec<DeliveryStatus>,
  correction: Option<EvidenceRef>,       // ground-truth ref for a Revision event
  outcome: Sent | Silent | Denied | Failed | PendingApproval | Superseded,
}
```

- `trace_ref` is generated from the correlation key plus process generation; the
  attempt number lives in `TraceAttempt`, not in `trace_ref`.
- Synthetic `local_id` is a typed namespace string such as
  `topic:<TopicRef>`, `approval:<ApprovalRef>`, or `admin:<monotonic event id>`.
  It is not a WhatsApp id.
- Store traces append-only for 90 days; older traces may be compacted only into a
  derived projection that preserves refs and outcome.
- Receipts may carry `job_id: 0`; correlate on stored `wa_message_id`, never on
  that placeholder job id alone.
- Shadow traces must have `mode: Shadow` and never execute a side effect.
- Audit prose is generated from traces; traces are never reconstructed from audit.

## 12. Ownership table

| Type/action | Created by | Mutated by | Consumed by |
|---|---|---|---|
| `TutorObservation` | `wa-whatsapp` perception adapter | nobody (append-only fact) | driver, trace writer |
| opaque↔raw ref maps | perception adapter / binder | binder only | validator, binder |
| `TypedSessionEvent` | use case from verified outcomes | append-only; compaction appends `Compacted` | working-set builder |
| `WorkingSet` | working-set builder | nobody; rebuilt per observation | driver |
| `EvidenceRef`/provenance | research/tool evidence recorder | append-only | driver, validator, trace |
| `CapabilityView` | capability source adapter | config reload only | validator, driver, capability answer |
| `resolve_referent` result | deterministic referent resolver | nobody | working-set builder, driver, trace |
| `ControlCommand` parse | deterministic control parser | nobody | use case; never the driver |
| approval state/fingerprint | `wa-agent` use case | consume exactly once at execution | `wa-state`, `wa-web`, validator, trace |
| `[redesign]` flag flip | operator via local config or admin API | configuration watcher / admin handler | phase gates, audit event |
| `TutorAction` | one `TutorDriver` | nobody | validator |
| `ValidationResult` | deterministic validator | nobody | binder, trace |
| `BoundAction` | binder | nobody | outbound sink |
| queue job / WhatsApp id | whatsrust queue | whatsrust queue | trace correlator |
| `Trace` | trace writer | append-only | audit projection, replay tests |

## 13. Fixture storage and privacy

- Redacted model-facing fixtures live in `tests/fixtures/observation-action/`.
- Transport-only binding fixtures live in `tests/fixtures/transport-only/` and are
  read only by binding contract tests.
- A test must assert that no raw id, raw jid, stanza id, vcard, media bytes, or
  provider JSON appears in any model-visible fixture, prompt snapshot, or trace
  projection.
- Fixtures keep sequence order and trust labels. They do not carry token values.

## 14. Kill switch and rollout flags

No WhatsApp message can flip a flag.

Config schema v4 adds:

```toml
[redesign]
observation = "legacy" | "shadow" | "active"
memory = "legacy" | "shadow" | "active"
actions = "legacy" | "shadow" | "active"
driver = "legacy" | "shadow" | "active"
trace = "legacy" | "shadow" | "active"
presence_fresh_line_window_secs = 900
presence_ping_confidence_threshold = 80
```

Rules:

- Flags are local config or authenticated admin API only; hot-reloadable without
  restarting the bridge. The admin flip is
  `POST /admin/redesign/flags` with bearer auth, an operator-only reason string,
  and an audit event `redesign.flags.changed` containing old/new flags, actor,
  reason, and resulting cascade.
- `legacy` runs the current path. `shadow` computes typed artifacts with no side
  effects. `active` uses the typed path for the phase's responsibility.
- `shadow` may be enabled for any phase regardless of earlier phase state; its
  artifacts may be incomplete and the trace must record which earlier phases were
  not `active` (ADR-0034).
- Setting a phase to `active` requires all earlier phases to be `active`; an
  invalid reload is rejected with `redesign.flags.rejected` and changes nothing.
- Flipping an earlier phase back to `legacy` cascades all later phases, whether
  `shadow` or `active`, to `legacy` in the same reload. No later phase computes on
  a legacy foundation.
- Already enqueued jobs are allowed to drain; no new bound action is admitted
  after a flip to `legacy`.
- Consumed approvals remain consumed; pending approvals are revalidated under the
  active gate at execution time.
- Migrations are forward-only with nullable/defaulted new columns; rollback is a
  behavior flag flip, not a schema rewind.
- Only the operator flips flags, through local config or the authenticated admin
  route. The driver and WhatsApp chat cannot request a flag change.
- The bare-ping grammar produces a typed `DiscourseSignal` with explicit confidence
  and a fixed canonical form set; it is not a prompt wordlist or an open token
  matcher. It is replay-tested against the bare-ping fixtures and never makes
  prose containing `?` into a presence ping. Changing the confidence threshold or
  window requires replay evidence; changing the grammar or `DiscourseSignal`
  requires a new ADR.
- A temporary rollback must be documented within 24 hours and removed within 72
  hours unless a new ADR extends it.
- A clean observation window means at least 24 hours **and** 50 real inbound
  sequences, zero critical invariant failures, complete traces for every
  sequence, and no unexplained text divergence.

## 15. Stop rule

If implementation discovers a need to change any schema, trust rule, action arm,
control surface, or binding rule in this document, work stops. Write a new
numbered ADR, update this contract, commit, push, and only then resume.
