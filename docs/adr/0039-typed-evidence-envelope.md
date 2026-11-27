# ADR-0039: Typed evidence envelope on observed events

- Status: Accepted
- Date: 2026-11-27
- Amends: ADR-0035, ADR-0037, `docs/redesign/08-type-and-policy-schemas.md` §3/§4/§9

## Context

Contract 08 deliberately keeps `ContentKind::Control` narrow: it carries an opaque
`EvidenceRef` for a command argument, not a prose copy of the argument. The
transport binder owns the labeled excerpt behind that ref. ADR-0037 made typed
evidence durable, but the typed use case had no way to receive the binder's
evidence for one observation. Without it, exact operator commands such as
`/reply <text>`, `/say <text>`, `/search <query>` and `/ask <question>` lose their
payload before `decide()`, and moderation or reply approvals cannot bind to the
phrase they authorise.

Adding a prose argument to `ContentKind::Control`, exposing raw text through
`RawContext`, or letting the model resolve an evidence ref from group text would
all widen the trust boundary. None is acceptable.

## Decision

### 1. Evidence travels with the observation

`ObservedEvent` gains `evidence: Vec<EvidenceRecord>`. It is the typed envelope of
labeled excerpts the binder created for this one observation. The use case appends
these records to `TypedStateRepository` before `decide()` and passes the same
records into `DecisionContext.evidence`.

`RawContext` remains limited to trusted local keys (`chat`, `message`, `sender`).
No raw text, JID, stanza id, or provider JSON is added to it.

### 2. Binder-owned trust labels

The transport binder emits evidence with one canonical label per source:

- verified operator command arguments: `ControlCommand`;
- quoted group text: `QuotedGroupText`;
- edited text and direct captions: `DirectGroupText`;
- fetched research pages: `ToolEvidence`.

Every record keeps its opaque `EvidenceRef` and `SourceKind`. The model sees only
the labeled excerpt and provenance, never the raw identifier.

### 3. Exact ref correspondence

The evidence envelope uses the same `EvidenceRef` values already present in
`TutorObservation.evidence_refs` and in the control `ControlKind` variants. No
second mapping or content-derived guess is permitted. If a ref is missing from
the envelope, the corresponding command is malformed and the action is silence,
never a guessed payload.

### 4. No new command grammar

This record does not add, widen, or reinterpret any slash command. `/react 👍`
stays valid; `/react to this` stays malformed ordinary chat. The envelope only
preserves the already-parsed, already-bounded payloads.

## Consequences

- Operator slash commands keep their typed payload through the authority step and
  into fingerprint-bound approvals.
- The model still cannot choose a chat, target, permission, or bridge operation.
- The trust label travels with the excerpt, so a control argument cannot be
  mistaken for group text or tool evidence.
- All adapters and fakes constructing `ObservedEvent` must supply the envelope;
  the final codebase has no path that silently drops it.
