# 0009 — Scheduling and durability

- Status: Accepted (tiered)
- Date: 2026-11-26

## Context

JAMB tutorials need cadence and a "next topic" cursor. Approvals may need to
survive hours or a VPS reboot mid-flight.

## Decision

Three tiers, in order of adoption:

1. One-shot sends: `whatsrust` `enqueue_op_at(...)` — durable in SQLite already.
2. Recurrence: `wa-scheduler::TopicScheduler` plus `next_due` in
   `StateRepository` today (ADR-0019); a cron parser may be added behind
   `Cadence::Cron` later.
3. Full replay: Restate (single Rust binary, embedded RocksDB, Rust SDK 0.13)
   for per-chat virtual objects, durable timers, and approval awaits. Temporal is
   the heavier alternative; n8n/Windmill are non-Rust options.

## Consequences

- Scheduler never decides lesson content; it only dispatches due jobs.
- No Restate dependency in the skeleton; adding it is a `wa-scheduler` change.
- Restate SDK warns it may break across releases; pin server/SDK versions.
