# ADR-0041: Typed model routing without task selection

- Status: Accepted
- Date: 2026-11-27
- Builds on: [ADR-0036](0036-clean-cutover-and-legacy-retirement.md),
  [`08-type-and-policy-schemas.md`](../redesign/08-type-and-policy-schemas.md) §6/§12

## Context

The typed redesign deleted `/tutor` and `/classify` from the control plane, but
the configuration still carries task-keyed `ModelRoute` entries and a
`TaskKind::Tutor` constant in the provider adapter. That leaves a dead selector
that group text once appeared able to influence, and it keeps a legacy type
alive only to choose one route. `max_tool_calls_per_turn` is likewise unused:
typed research and lesson steps have their own explicit adapter bounds.

Research evidence is now a typed `EvidenceRecord`. Cleaning `[R1]`-style labels
out of prose snippets preserves a legacy digest grammar that no longer exists.

## Decision

1. `TaskKind`, `classify_task`, and task-keyed routing are removed. Group text
   never selects a model, route, or tool permission.
2. In config schema v5, `ModelRoute` becomes an ordered model candidate with
   `model` and optional `fallback` models. It has no `task` field. The first
   configured candidate is primary; `default_model` is the safety fallback when
   no route is configured or when a configured candidate is unavailable.
3. `model_for(settings)` is a pure function of trusted settings. The provider
   adapter builds its candidate list from the primary, its configured fallbacks,
   and `default_model`, deduplicated in that order.
4. `Limits.max_tool_calls_per_turn` is removed. The typed ports and adapters
   keep their own explicit, bounded evidence, prompt, and fetch limits.
5. `[R1]` marker stripping is removed from research evidence normalization.
   Typed evidence is already labeled and needs no prose digest repair.

## Consequences

- Existing v5 config files with `task = ...` route fields are rejected at parse
  time; configuration must be migrated to ordered model candidates.
- Provider selection remains config-owned and fail-closed. No WhatsApp message
  can change the candidate order or add a route.
- Historical ADRs and changelog entries retain their original wording as
  history; they are not rewritten.
