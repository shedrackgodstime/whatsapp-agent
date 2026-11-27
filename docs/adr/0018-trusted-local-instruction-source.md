# 0018 — Trusted local instruction source

- Status: Accepted
- Date: 2026-11-26

## Context

The repository already ships `config/AGENTS.md` and `config/skills/*/SKILL.md`,
but the reasoner could not see them. Group messages are untrusted and must never
become instructions, so the missing context has to come from a separate, trusted
channel. The config schema is already at v3 and should not change just to load
operator notes.

## Decision

- `wa-domain` owns a synchronous `SkillSource` port returning typed `Skill`
  values. `DecisionContext.skills` carries them separately from
  `DecisionContext.inbound`.
- `wa-config::FileSkillSource` is the only production reader of instruction
  files. It loads `AGENTS.md` as `global-instructions` and each
  `skills/*/SKILL.md` as one named skill with simple YAML-like frontmatter.
- `wa-agent::Agent` calls `SkillSource::load()` on every turn, so SSH edits take
  effect without a watcher or a restart. Missing files are allowed; malformed
  frontmatter and files over 8,000 characters fail closed as `PortError`.
- `RigReasoner` sends these as `trusted_instructions` and keeps untrusted group
  text in `untrusted_message`. It takes at most 8 skills and 2,000 characters
  per body. Local instructions may guide style and topic order; they do not
  create tools, recipients, or approvals.
- Tests cover parsing, the adapter contract, prompt labeling, and an agent-level
  reasoner that can only answer from a loaded skill.

## Consequences

- No config schema bump and no new watcher are needed for instruction edits.
- Replacing the file format is a `wa-config` change plus a `SkillSource`
  conformance test; agent and domain logic stay unchanged.
- Because files are re-read per turn, an operator can accidentally remove
  guidance mid-conversation. The audit trail records decisions, not file
  contents, so instruction edits should be made deliberately over SSH.
