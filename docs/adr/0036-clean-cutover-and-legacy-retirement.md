# 0036 — Clean cutover and legacy retirement

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0033](0033-observation-action-architecture.md),
  [0034](0034-redesign-flag-dependency-semantics.md),
  [0035](0035-typed-observation-persistence.md),
  [`06-migration-plan.md`](../redesign/06-migration-plan.md),
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md)

## Context

Phase 1 added the typed observation foundation while leaving the legacy
`Inbound`/prompt-patched reasoning path live, as the migration plan required.
That produced two grammars, two capability descriptions, two control parsers,
and two sets of ports. The operator has directed that the next work must remove
all legacy code before adding anything else, and that the finished codebase
must have one coherent typed design rather than parallel paths.

Deleting the legacy path before its typed replacement exists would degrade the
group and violate the governing rule "only improve, never go back". The safe
way to satisfy both instructions is a replacement-first clean cutover: build
the remaining typed path, prove parity on recorded observations, then delete
the legacy path in the same change that makes the typed path authoritative.

## Decision

1. **Amend the phase order.** Phases 2–7 of
   [`06-migration-plan.md`](../redesign/06-migration-plan.md) are executed as
   one clean-cutover track: typed memory/evidence, typed actions, deterministic
   validation/binding, authority-led driver, trace lifecycle, then retirement.
   No new feature logic is added to any legacy module.
2. **One path at the end.** The cutover commit removes the legacy `Inbound`
   port and mapper, prompt-patched text handling, the old control parser and
   task classifier, the old capability prose projection, and the phase flags.
   One observation type, one control grammar, one action union, one validator,
   one binder, one driver, and one trace path remain.
3. **Replacement before deletion.** Legacy code may be deleted only after the
   typed replacement passes the parity gate below. Deletion is never used to
   make a failing test pass.
4. **Parity gate.** Before deletion, all recorded scenarios must replay as
   typed observations and bound actions: msg 112/113 and msg 359/422 referent
   cases, bare-ping perception, `/react 👍` versus `/react to this`, reactions,
   edits, revokes, receipts, media, presence, outbound status, approval-binding,
   moderation approval, chat allowlisting, and WhatsApp-native presentation.
   No raw chat, message, actor, JID, media byte, or provider JSON may appear in
   model-visible fixtures, prompts, or traces. The 08:14 WAT capability answer
   stays untouched as an audit probe.
5. **Config schema v5.** The five `[redesign]` phase flags are removed. A single
   trusted boolean `tutor_enabled` remains as the kill switch; `false` denies
   outbound side effects and does **not** fall back to legacy behavior. Local
   config and the authenticated admin plane are the only sources of this value.
   This supersedes contract §14's five-flag rollout semantics for the final
   cutover; ADR-0033 and ADR-0034 remain historical for earlier shadow work.
6. **Live process safety.** The running bridge binary stays as-is during the
   rebuild. No test WhatsApp messages, second bridge, unlink, systemd unit, or
   restart are part of this work. Deployment of the cutover is a separate,
   explicitly authorized operator action.
7. **Safety invariants are unchanged.** The model never chooses a chat,
   target, approval, fingerprint, permission, or raw id. Group text is data.
   Only exact operator slash commands are control-plane. Destructive actions
   stay behind chat-bound, fingerprint-bound, single-use approval. There is no
   shell in WhatsApp.

## Consequences

- The codebase converges on the typed contract in one visible cutover instead
  of carrying duplicate paths for several phases.
- Schema version moves from 4 to 5; configuration files must be updated in the
  same commit that removes the phase flags.
- Existing `Inbound`-based contracts and tests are replaced by typed
  observation/action contracts, not merely renamed.
- The final commit is larger than an incremental phase, but every gate runs
  before deletion and the live process is untouched until deployment.

## Alternatives considered

- **Delete legacy immediately.** Rejected: it removes working behavior before
  parity evidence exists and can degrade the group.
- **Keep Phase 7 retirement as originally sequenced.** Rejected by the operator:
  it leaves a mixed codebase and two grammars for too long.
- **Keep the phase flags after cutover.** Rejected: with no legacy path,
  `legacy`/`shadow` states are misleading. One boolean kill switch is clearer.
