# WhatsApp tutor redesign contract

This directory is the written contract for rebuilding the agent layer. It exists so
we stop solving observed symptoms with prompt patches and start improving the
structure deliberately.

**Nothing in this directory is a live behavior change.** It is the specification we
agree on before code changes. Every later implementation decision must point back
to a section here or to a new ADR that supersedes it.

## Status

- Written: 2026-11-27
- Owner: operator + agent
- Scope: `wa-agent`, `wa-llm`, `wa-domain`, `wa-state`, `wa-whatsapp`, and their
  contracts with `whatsrust`
- Live constraints remain: one linked device, one bridge process, bounded sends to
  the configured group, no test WhatsApp messages, no unlink, no systemd install.

## Documents

1. [01 — Improvement charter](01-charter.md) — what "only improve" means, what is
   forbidden, and how we decide a change is allowed.
2. [02 — Conversation surface](02-conversation-surface.md) — every variable and
   scenario we can observe in a WhatsApp conversation, including the case studies
   that exposed the current design failure.
3. [03 — whatsrust capability map](03-whatsrust-capability-map.md) — what the
   transport already gives us and what we currently throw away.
4. [04 — Current architecture debt](04-current-architecture-debt.md) — the blunt
   audit of where strings replaced structure and where heuristics mask missing
   design.
5. [05 — Agentic design research](05-agentic-research.md) — what open-source
   agentic systems do differently and which ideas are worth borrowing.
6. [06 — Migration plan](06-migration-plan.md) — phased path from today's driver to
   the observation-action architecture, with no live behavior regression.
7. [07 — Validation and non-regression](07-validation-and-regression.md) — tests,
   shadow replay, live observation rules, metrics, and rollback.
8. [08 — Type, trust, and policy schemas](08-type-and-policy-schemas.md) — the
   normative Rust-level shapes, opaque refs, trust labels, exact command grammar,
   referent algorithm, capability path, trace schema, ownership, and kill switch.

The formal boundary decision is in
[ADR-0033](../adr/0033-observation-action-architecture.md).

## The one-sentence thesis

> Treat whatsrust events as typed observations, let one authority-led tutor decide a
> small typed action, validate and bind that action deterministically, execute it
> through the durable whatsrust queue, and record a replayable trace — instead of
> flattening the world into prompt prose and patching the model after each failure.

## What we are not doing

- We are not adding a framework just to have one.
- We are not adding more prompt sentences as the primary fix.
- We are not building a multi-agent debate crew.
- We are not letting the model name chats, messages, approvals, permissions, or
  raw WhatsApp identities.
- We are not sending test messages to the live group.
- We are not removing a safety guarantee to make a behavior "work".

## How to use this contract

Before changing code, answer these three questions in the change description:

1. Which section of this contract does the change implement?
2. Which typed structure becomes richer, or which heuristic becomes unnecessary?
3. Which existing guarantee is preserved, and how is that proven?

If a proposed change cannot answer all three, it is a patch, not an improvement.

All known decisions and deviations must be written and pushed before Phase 1. If
implementation discovers a new decision — a new schema, trust rule, action arm,
control surface, or binding rule — work stops. Write a new numbered ADR, update
this contract, commit, push, then resume. Implementation never improvises around
a missing decision.
