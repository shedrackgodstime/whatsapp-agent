# 0014 — Versioning and change playbook

- Status: Accepted
- Date: 2026-11-26

## Context

"Easy to change" must be operationally defined, otherwise it is a slogan.

## Decision

- `docs/CHANGE-PLAYBOOK.md` is authoritative: for each intended change it names
  the crates touched and the crates that must not change.
- Semver: patch = internal fix; minor = additive port method/variant/feature or
  backward-readable migration; major = port signature change, removed variant,
  config schema bump, or crate removal.
- `Settings::schema_version` and migration numbers are part of the contract.
- Every structural PR updates CHANGELOG and, where needed, an ADR.

## Consequences

- Reviewers can reject a PR purely on blast radius, before discussing code style.
- A change that crosses a "does not touch" cell requires an ADR superseding the
  relevant decision first.
