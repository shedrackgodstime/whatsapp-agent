# 0020 — Live runtime hardening

- Status: Accepted
- Date: 2026-11-26

## Context

The first end-to-end run with a real linked device and a live topic exposed two
runtime failures that offline tests did not:

1. The config watcher reacted to `Access` events on `config.toml`. Reloading the
   file reads it, which emitted another access event, so the watcher reloaded
   itself in a tight loop. A cloned `watch::Receiver` made every notification
   replay indefinitely. The log grew to 155k lines in seconds and starved the
   inbound, topic, and web loops.
2. With a live bridge and a due topic, a Tokio worker overflowed its default
   stack. The bridge has deep async call chains through the transport and Signal
   session handling. Setting `RUST_MIN_STACK=33554432` externally kept the
   process alive, but relying on an operator environment variable is not a
   runtime guarantee.

## Decision

- `FileConfigProvider` only treats `Create`, `Modify`, and `Remove` events for the
  exact configured file as reload candidates. Ordinary reads, greps, and the
  reload's own access no longer trigger another reload.
- A parsed `Settings` change is compared against the current snapshot before a
  notification is sent; a metadata-only or no-op event cannot wake the agent.
- `changed()` awaits one shared `watch::Receiver` behind an async mutex instead
  of cloning a stale receiver on every call, so each notification is observed
  exactly once.
- `wa-app` builds its Tokio runtime explicitly with a 32 MiB worker stack. The
  composition root owns this decision; the live service no longer depends on
  `RUST_MIN_STACK`.
- Unit tests cover access-event filtering and the existing hot-reasoner swap
  test still passes.

## Consequences

- Reading config files from SSH, tests, or log shipping cannot start a reload
  loop. Real config edits still reload without restart.
- Live transport runtime stability is part of the binary, not an environment
  convention. The 32 MiB stack is virtual memory per worker and is bounded by
  the runtime's worker count.
- Live validation showed one topic repeatedly driving **AI Test Group**: due-only
  sends at exact 60-second cadence, cursor advance after each send, no duplicate
  between ticks, edited lesson body picked up without resetting the cursor, and
  no immediate resend after restart. Inbound group replies stayed held until an
  explicit fingerprint-bound approval sent one real, bounded reply to the same
  group; replay and tampered fingerprints failed closed.
