# ADR-0040: Approval bound-action integrity

- Status: Accepted
- Date: 2026-11-27
- Builds on: [ADR-0037](0037-typed-state-and-approval-persistence.md),
  [ADR-0038](0038-moderation-target-binding.md),
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md) §6/§11

## Context

ADR-0037 stores the exact `BoundAction` an approval authorises and defines a
fingerprint over chat ref, action kind, bound target, canonical content hash, and
capability version. The current transition path checks only that the operator
supplied the stored fingerprint string. A changed stored payload that keeps the
old fingerprint would still be executed. That is a trust gap: the fingerprint
must authenticate the payload, not merely decorate it.

The capability version was part of the fingerprint input but was not persisted on
the approval, so the payload could not be revalidated after creation or restart.

## Decision

1. `Approval` gains `capability_version: String`. It is copied from the trusted
   `CapabilityView` when the approval is created and is never derived from chat
   text. Legacy stored approvals without the field deserialize with an empty
   version and fail closed.
2. The domain owns one canonical derivation of an approval's fingerprint from
   its stored fields. It reuses the same `bound_target_ref` and `bound_text`
   helpers used by the runner, so there is only one binding grammar.
3. `consume_approval` and `deny_approval` in both `wa-state` and the in-memory
   fake require the stored fingerprint to equal the recomputed fingerprint before
   they accept the operator-supplied fingerprint. A mismatch leaves the approval
   pending and executes nothing.
4. No approval field becomes model-visible, and no new bridge operation,
   permission, or chat target is introduced. A tampered or legacy approval must
   be requested again through the normal typed path.

## Consequences

- A bound action cannot be swapped after approval without invalidating the
  fingerprint, including after a process restart.
- Existing approvals created before this ADR are refused; the operator must
  approve a freshly created binding.
- The runner, validator, state repository, and parity tests share one definition
  of an approval's target and canonical text.
