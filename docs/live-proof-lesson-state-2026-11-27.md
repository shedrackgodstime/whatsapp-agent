# Live proof — explicit lesson state (2026-11-27)

> Historical record. The phase/classifier mechanism proved a continuity bug but
> was rejected as the interaction design. It is superseded by
> [ADR-0025](adr/0025-tutor-session-driver.md); do not use this record as current
> behavior.

## Setup

- Binary: `cargo build -p wa-app --features live`, run from
  `/tmp/opencode/wa-live-e2e` with that directory's `config/` and `.env`.
- Group: `120363414161396572@g.us`. Bot account: `2349127019076`.
- Device `whatsapp-agent-e2e` remained linked; no unlink, pairing, or
  destructive action was performed.
- All workspace tests and `cargo clippy --workspace --all-targets --all-features`
  passed before the live run.

## What was verified

1. Startup applied migration `0003_lesson_state.sql` to the existing
   `var/agent.db` (schema versions 1, 2, 3 present). The `lesson_state` table
   started empty because the group predates explicit state.
2. A student reply was sent from the student account with answer text
   `Yes — if net force is zero, acceleration is zero, ...` (send id
   `3EB0AC7949F05DFC86D680`). The runner reconstructed the cursor from the newest
   `lesson.opened` audit event (`newton-laws-model-led-2026-11-26-retry`) and the
   last tutor question instead of resetting to a blank lesson.
3. The tutor replied on Newton's Laws, not Transport in Plants, and asked a new
   question (message id `3EB083099B36E0125191C8`). The first build stored the
   whole explanatory paragraph as `current_question`, exposing an extraction
   weakness.
4. `last_question` was tightened to store only the final question sentence, and
   the service was rebuilt and restarted. A real student message (`I don't know`)
   was answered on topic (message id `3EB07EBA26C05DF9A01411`).
5. A second test answer, `The resultant force must be zero, right?` (send id
   `3EB0DB12076B0551D60431`), produced a quote-bound Newton reply (message id
   `3EB071D7E667E27845912D`) and a clean stored cursor:
   - `topic_id`: `newton-laws-model-led-2026-11-26-retry`
   - `current_question`: `What is the SI unit for force, and what does it represent?`
   - `last_student_answer`: `The resultant force must be zero, right?`

## Result

The tutor now carries an explicit, durable lesson cursor. It stayed on Newton's
Laws across three consecutive student turns and no longer re-opened the
tutorial. The remaining dated topics (`jamb-photosynthesis-model-led-2026-11-27`
and `jamb-respiration-model-led-2026-11-28`) were still Pending and scheduled;
the service was left running to dispatch them on time.

## Follow-up observation: the question loop

Reading the group history after stopping the runner showed that topic drift was
gone but a second failure mode was visible. The student repeatedly said
`Makes me understand first, before asking questions`, `You don't even care if I
understand or not, you just keep asking questions`, `I'm tired of endless
questions`, and `Is that how I will grappse the concepts? With endless
questions?`. Each time the tutor acknowledged the complaint and then asked
another question, once even saying it was not just asking questions immediately
before doing exactly that. The same question was also rephrased twice.

Fix applied before restart:

- `LessonState.phase` is now `checking` or `explaining`.
- A pure `classify_student_turn` policy maps explicit confusion and pacing
  feedback to `NeedsExplanation`. This is a pedagogical classification, not a
  command channel; it cannot choose chats, tools, approvals, or topics.
- On an explanation turn the reasoner receives `trusted_student_turn:
  needs_explanation` and an `explaining` phase, is told to teach one worked
  example and ask no question, and the runner refuses to store a question from
  that reply. The next genuine answer resumes `checking` with one fresh
  question.
- `AGENTS.md` and `skills/jamb-tutor/SKILL.md` were updated in both the repo and
  the live config mirror; hot reload picks them up without another restart.

The service was restarted at 05:40 UTC with the new binary. All workspace tests
and clippy are clean.

Artifacts: `/tmp/opencode/wa-live-e2e/live-2026-11-27.log`,
`/tmp/opencode/wa-live-e2e/var/agent.db`, and the `/audit` endpoint on
`127.0.0.1:8081`.
