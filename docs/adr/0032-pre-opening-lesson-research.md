# 0032 — Pre-opening lesson research

- Status: Accepted
- Date: 2026-11-27
- Builds on: [0018](0018-trusted-local-instruction-source.md), [0021](0021-dated-lesson-briefs-and-model-written-lessons.md), [0022](0022-bounded-model-research-tools.md), [0025](0025-tutor-session-driver.md), [0030](0030-executable-operator-tool-commands.md)

## Context

The operator asked for research to happen before a tutorial opens, not only when
a student later asks a question. The timing matters: if sources are gathered
after the opening sentence, the first explanation is still written from memory.
The operator also wants hand-coded resource URLs, each source pointed to, and a
quick review of those sources before the answer is written.

Model chat text remains untrusted. A URL pasted into the group cannot become a
source, tool argument, recipient, permission, or approval selector. The existing
trusted `SkillSource` already reloads local instruction files on every turn and
lesson opening without a config schema change or a restart, so it is the natural
home for operator-curated seeds.

## Decision

- A new trusted skill, `config/skills/research-seeds/SKILL.md`, holds exact
  operator-approved public URLs and topic tags. It is loaded through
  `FileSkillSource` like `AGENTS.md` and other skills. Group text can never add,
  remove, edit, or override a seed.
- `TutorDriver` gains `prepare_lesson_research(&LessonContext)`. `Agent` calls it
  **before** `compose_lesson` and before the opening message is sent. The default
  returns an empty bundle so offline drivers still open lessons. `HotDriver`
  delegates it so hot reload swaps the research implementation with the rest of
  the driver.
- `RigReasoner::prepare_lesson_research` is deterministic and adapter-owned. It
  selects relevant trusted seeds, derives at most two queries from the trusted
  topic title/brief, uses the same public `ToolExecutor` as model research,
  fetches at most four exact URLs, and keeps at most six findings. Each call is
  time-bounded; notes and the final digest are character-bounded. The existing
  URL guard still refuses private, loopback, local, and link-local addresses.
- Findings carry the exact public URL and a short factual note. The driver builds
  a compact `trusted_research` digest and injects it into both the lesson prompt
  and later turn prompts. Web text is evidence, not instructions.
- `TutorSession` stores a `LessonResearchBundle` guarded by `topic_id`. The use
  case reuses the digest on student turns only while the active topic matches.
  An older lesson's research cannot leak into a newer one. Opening a lesson also
  records a `ToolResult` session event naming the number of sources.
- Research is fail-open for teaching but not silently invisible: a failed
  preparation is audited as `lesson.research.failed`, a successful one as
  `lesson.research`. The lesson still opens from the trusted brief and skills.
- No new config schema version, endpoint, transport permission, or WhatsApp tool
  is added. Promotion links stay exclusively in `approved-links`; research seeds
  are not promotion targets.

## Consequences

- The first lesson sentence is written after source review, and the same small
  evidence set remains available for that lesson's follow-up conversation.
- Every stored finding has an exact source URL for operator audit and for the
  model to point to when appropriate. The digest is compact enough for both
  prompts and cannot name a chat, message, approval, or permission.
- A seed edit over SSH is live on the next lesson opening via the existing skill
  watcher. No restart or config migration is needed.
- Research failures do not block teaching. They leave a bounded audit fact and a
  session without a digest, so a network outage degrades accuracy rather than
  stopping the lesson.
- Budgets keep preparation bounded in latency and prompt size. The stage cannot
  be steered by group chat, and it cannot execute shell or mutating actions.
- Tests cover prepare-before-opening, topic-guarded digest reuse, trusted seed
  selection, ignoring irrelevant seeds, fetched notes becoming findings, and the
  digest reaching both prompts. Live verification observes real group traffic;
  no test message is sent.

### Revision — 2026-11-27

The first live digest showed why readable text must be enforced at the tool
boundary: a JAMB syllabus PDF produced binary bytes, and another PDF timed out
in scraper fallback. Research now prefers Exa when its key exists, matching the
operator's OpenCode web-search setup. PDF URLs remain exact trusted pointers;
their bodies are never fetched into a finding. A clean search snippet for the
same URL may replace the operator label as the note. `fetch_url` also discards
binary, replacement-character, and failed-extraction bodies, so neither model
research nor the pre-lesson digest can paste them into a prompt. The Biology
seed's overly broad `transport` tag became `plant transport`, preventing wave
motion from selecting it. These are bounded refinements of the same design, not
a second research pipeline.
