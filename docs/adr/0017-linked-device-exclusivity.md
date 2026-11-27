# 0017 — Linked-device exclusivity

- Status: Accepted
- Date: 2026-11-26

## Context

Live validation used a SQLite backup of an existing paired `whatsrust` session so
the original bridge's DB file and lock would remain untouched. The isolated
`wa-app --no-default-features --features live` process started cleanly, passed
`/health` and `/ready`, authenticated with WhatsApp, reached
`offline sync completed — real-time messages active`, and reported
`WhatsApp connected`. It made no sends and created no approvals or audit rows.

However, WhatsApp treats the copied DB as the **same linked device**, not a new
companion. Both processes authenticated and then received
`conflict=replaced` / `StreamReplaced` warnings, each displacing the other. The
test process was shut down with SIGINT and logged `graceful shutdown complete`;
the original bridge reconnected and its health endpoint returned `Connected`.

Copying the SQLite file is therefore isolation for the local database, not for
the network identity.

## Decision

- Exactly one live process may own a linked device identity at a time.
- Testing against an existing session requires quiescing the other bridge first,
  then restarting and verifying it afterwards. This needs explicit operator
  consent because it changes a running service.
- The preferred production shape is a dedicated linked session for
  `whatsapp-agent`; a copy of another bridge's DB is not a separate device.
- `wa-app` keeps live transport opt-in and sends behind approvals, so a test
  connection cannot accidentally send without an explicit operator action.

## Consequences

- A copied-session smoke test can prove build, config, pairing reuse, and
  connection, but cannot prove inbound handling while the original bridge runs.
- End-to-end inbound validation needs either a short maintenance window or a
  freshly linked session. That validation is now complete: `live_observe` paired
  a brand-new device, authenticated, and received group and direct text messages
  while the original bridge kept running. No `StreamReplaced`/`conflict=replaced`
  occurred, confirming a dedicated session is the correct shape. The temporary
  device must be unlinked from WhatsApp after the check.
- Operational docs must state this rule; otherwise a "safe" DB copy still causes
  client churn on the WhatsApp network.
