# 0006 — State and migrations

- Status: Accepted
- Date: 2026-11-26

## Context

Dedupe, topics, approvals, and audit must survive restarts; tests must not need a
database.

## Decision

- `StateRepository` lives in the domain.
- `wa-state::SqliteState` is the production adapter with numbered SQL files under
  `crates/wa-state/migrations/`, applied in order through a `schema_migrations`
  table.
- `wa-state::InMemoryState` (from domain fakes) is the reference implementation
  used by use-case tests and the contract suite.
- Complex domain values are stored as JSON payloads with explicit `From` mapping;
  domain types do not gain SQL annotations.

## Consequences

- SQL changes are confined to `wa-state`.
- No compile-time checked queries yet (rusqlite chosen to match `whatsrust`);
  contract tests guard behavior.
