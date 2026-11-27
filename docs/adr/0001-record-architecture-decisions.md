# 0001 — Record architecture decisions

- Status: Accepted
- Date: 2026-11-26

## Context

The project's value is in how easily it changes. Decisions about boundaries are
easy to forget and expensive to rediscover.

## Decision

Use numbered ADRs in `docs/adr/`. Any change that alters a boundary, dependency
direction, port signature, error policy, config schema, or deployment shape must
add or supersede an ADR in the same PR.

## Consequences

- Slightly more writing per structural PR.
- Future contributors can see why a boundary exists, not just what it is.
