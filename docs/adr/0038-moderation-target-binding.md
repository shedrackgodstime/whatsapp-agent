# ADR-0038: Moderation target binding

- Status: Accepted
- Date: 2026-11-27
- Amends: ADR-0036, ADR-0037, `docs/redesign/08-type-and-policy-schemas.md` §5/§6/§9

## Context

ADR-0036 requires `ModerateRevoke` and `ModerateRemove` to be behind a chat-bound,
fingerprint-bound, single-use approval. The first typed action union recorded a
moderation kind and reason but no durable target, so an approval could not name
the exact message or actor it authorised. Carrying a raw JID or message id into
the action would violate the opaque-reference rule.

## Decision

### 1. Moderation action target

`TutorAction::RequestModeration` carries a typed `target_ref: OpaqueRef`:

- `ModerateWarn` and `ModerateRevoke` bind to the current inbound message ref.
- `ModerateRemove` binds to the current inbound actor ref.

The authority sets this from the verified current observation. Group text cannot
supply a target, and no model output can alter it.

### 2. Validation context actor

`ValidationContext` gains `actor_ref: OpaqueActorRef`. The validator rejects a
moderation target that is not one of the current turn's bound refs. React and
moderation targets are both replaced/confirmed at bind time from the current
observation, never from an older cache or prompt string.

### 3. Bound mutation

`StateMutation::RecordModeration` carries `action: ModerationAction` and
`target_ref: OpaqueRef` in addition to its opaque `moderation_ref`. The concrete
`BoundAction` stored with a pending approval therefore contains the exact action
and target that will be executed after approval. The transport binder resolves
the opaque target only at execution time.

### 4. Approval fingerprint

No new fingerprint input is added: the bound action already hashes the target
through `bound_target_ref`, and the canonical content hash covers the remainder.
This record makes that hash correspondence explicit for moderation.

## Consequences

- Destructive moderation is bound to one current-turn target before an approval
  is created and cannot be retargeted by approved text or a later message.
- `ModerateWarn` stays non-destructive at the transport layer but is still
  recorded as a typed moderation fact.
- The approval payload remains free of raw WhatsApp identity.
