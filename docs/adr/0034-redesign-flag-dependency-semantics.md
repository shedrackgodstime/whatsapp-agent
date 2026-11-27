# 0034 — Redesign flag dependency semantics

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0033](0033-observation-action-architecture.md),
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md) §14,
  [`06-migration-plan.md`](../redesign/06-migration-plan.md) Phase 7

## Context

ADR-0033's contract defines five phase-scoped kill-switch flags under
`[redesign]`: `observation`, `memory`, `actions`, `driver`, and `trace`. Each is
`legacy`, `shadow`, or `active`.

Document 08 §14 says "enabling a later phase requires all earlier phases to be
`active`". Document 06 Phase 7 says to put every phase into `shadow` first, then
compare traces, then enable `active` in dependency order. Read literally, those
two instructions contradict each other: the shadow-first rollout cannot set
`memory = shadow` while `observation` is only `shadow`.

Phase 1 implementation hit this while defining config validation. Per the stop
rule in document 08 §15, work stopped instead of choosing an interpretation in
code.

## Decision

The dependency applies to **execution**, not to side-effect-free computation.

1. `shadow` computes typed artifacts and traces with **no outbound side effect**.
   A phase may be set to `shadow` regardless of the state of earlier phases.
   Shadow artifacts may be incomplete when an earlier phase is `legacy`; the
   trace must say what was missing.
2. `active` for phase *i* requires every earlier phase to be `active`. An invalid
   reload is rejected atomically with audit event `redesign.flags.rejected` and
   changes nothing.
3. Rolling any phase from `shadow` or `active` back to `legacy` cascades **all**
   later phases to `legacy` in the same reload. No later phase may compute on a
   legacy foundation.
4. Shadow artifacts never satisfy a production dependency. A phase that needs
   earlier typed data is incomplete (and traced as such) until that earlier
   phase is `active`.
5. Phase 7's order is therefore valid: all phases `shadow` for comparison, then
   `active` in dependency order observation → memory → actions → driver → trace.

This keeps the shadow window intact while preserving the hard rule that only
`active` phases can drive live behavior.

## Consequences

- Config validation rejects `active` out of order, but accepts `shadow` in any
  combination.
- Rollback is a single cascade; there is no mixed live state.
- Shadow traces must record which earlier phases were not active so a comparison
  is not mistaken for a complete run.
- No safety invariant changes. No outbound side effect is introduced by this
  decision.

## Alternatives considered

- **Literal §14 for both shadow and active.** Rejected: it makes the planned
  shadow comparison window impossible and would force live activation before
  evidence exists.
- **No dependency at all.** Rejected: a later phase could act on a legacy
  foundation, which §14 forbids for safety.
