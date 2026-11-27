# 0028 — Deterministic chat audit

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0027](0027-whatsapp-capability-projection.md)

## Context

The operator wants to audit the running tutor from the same WhatsApp group it
teaches in: “when I send `/audit` … you get it”. A previous in-chat capability
answer was produced by the model, so it could not be treated as a reliable
control-plane fact. Group text is otherwise untrusted data, so the request must
not become a general command channel or a way to prompt the driver into
claiming abilities it does not have.

## Decision

- `Settings.control_senders` is a top-level, default-empty allowlist. Entries may
  be phone numbers or full WhatsApp JIDs; matching compares the phone part so a
  live `234...@s.whatsapp.net` sender matches the configured phone number. It is
  hot-reloadable with the rest of config and needs no schema bump.
- `wa-domain::policy::control_command` is pure. It recognizes only exact
  `/audit` or `/audit N` with `1 <= N <= 12`, only from a configured sender, and
  never from a self-authored message. Unauthorized or malformed text returns
  `None` and falls through to ordinary chat; it is not audited as control.
- `wa-agent::Agent::handle_serial` screens, dedupes, rate-limits, and loads the
  trusted session first, then handles a recognized audit command before the
  driver. The model never sees the command and cannot alter the report.
- The reply is quote-bound to the exact verified inbound message. A
  `StudentMessage` event, the delivered `TutorMessage`, and a `control.audit`
  audit row are recorded; the open question is left untouched.
- The report is bounded and deterministic: lesson title, open-question state,
  counts and sanitized kind names from a capped audit window, a whitelisted
  `turn.driven` shape, a state-based recommendation, and the current capability
  posture with example phrasings.
- Raw audit detail is never printed to the group. Message ids, chat ids, job
  ids, sender ids, approval ids, and arbitrary student text are excluded.
  Unknown audit kinds and labels are sanitized before display.

## Consequences

- The operator can ask for status and capability guidance in the group without
  sending a scripted lesson message or trusting a model-written capability
  answer.
- A third participant sending `/audit`, or an authorized sender mistyping it,
  gets ordinary chat behavior. No privileged reply is produced.
- The group-visible report deliberately discloses metrics and capability rules,
  not internal identifiers or raw audit rows.
- Adding another chat command means a new typed `ControlCommand` variant, a new
  pure grammar, and a deterministic handler in `wa-agent`; it must not be added
  to the reasoner prompt.
