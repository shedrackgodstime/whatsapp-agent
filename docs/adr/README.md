# Architecture Decision Records

One ADR per boundary decision. An ADR is immutable once accepted; supersede it with
a new numbered record. A status note may point to the record that replaced a mechanism.

Status note: ADR-0017 and the early `live_observe` precedent describe initial
linked-device bring-up. ADR-0033 supersedes that validation mechanism: redesign
work observes the one running bridge, never a second session, fresh link, or
unlink. ADR-0036 supersedes the Phase 7 five-flag rollout in ADR-0033/0034 and
contract §14: the final cutover has one `tutor_enabled` kill switch and no legacy
fallback.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-workspace-and-crate-boundaries.md) | Workspace and crate boundaries | Accepted |
| [0003](0003-domain-purity-and-ports.md) | Domain purity and ports | Accepted (types updated by 0025) |
| [0004](0004-error-handling.md) | Error handling per layer | Accepted |
| [0005](0005-configuration-and-hot-reload.md) | Configuration and hot reload | Accepted (driver handle renamed by 0025) |
| [0006](0006-state-and-migrations.md) | State and migrations | Accepted |
| [0007](0007-model-provider-adapter.md) | Model/provider adapter | Accepted (provider pin; port superseded by 0025) |
| [0008](0008-whatsapp-transport-adapter.md) | WhatsApp transport adapter | Accepted (live, opt-in) |
| [0009](0009-scheduling-and-durability.md) | Scheduling and durability | Accepted (tiered) |
| [0010](0010-control-plane.md) | Control plane | Accepted (axum) |
| [0011](0011-feature-flags-and-independent-crates.md) | Feature flags and independent crates | Accepted |
| [0012](0012-toolchain-and-ci.md) | Toolchain and CI enforcement | Accepted |
| [0013](0013-safety-and-untrusted-input.md) | Safety and untrusted input | Accepted (wire superseded by 0025) |
| [0014](0014-versioning-and-change-playbook.md) | Versioning and change playbook | Accepted |
| [0015](0015-intent-only-decision-wire.md) | Intent-only decision wire | Superseded by 0025 |
| [0016](0016-stable-transport-build.md) | Stable transport build | Accepted |
| [0017](0017-linked-device-exclusivity.md) | Linked-device exclusivity | Accepted |
| [0018](0018-trusted-local-instruction-source.md) | Trusted local instruction source | Accepted (context renamed by 0025) |
| [0019](0019-topic-driven-lesson-dispatch.md) | Topic-driven lesson dispatch | Accepted |
| [0020](0020-live-runtime-hardening.md) | Live runtime hardening | Accepted |
| [0021](0021-dated-lesson-briefs-and-model-written-lessons.md) | Dated lesson briefs and model-written lessons | Accepted (`TutorDriver::compose_lesson` retained) |
| [0022](0022-bounded-model-research-tools.md) | Bounded model research tools | Accepted (tools expanded by 0025) |
| [0023](0023-conversation-bound-replies.md) | Conversation-bound replies | Accepted (binding retained by 0025) |
| [0024](0024-explicit-lesson-state.md) | Explicit lesson state | **Superseded by 0025** |
| [0025](0025-tutor-session-driver.md) | Tutor session driver | Accepted (prose rule amended by 0026) |
| [0026](0026-prose-questions-are-conversation.md) | Prose questions are conversation | Accepted |
| [0027](0027-whatsapp-capability-projection.md) | WhatsApp capability projection | Accepted |
| [0028](0028-deterministic-chat-audit.md) | Deterministic chat audit | Accepted |
| [0029](0029-capability-conversation.md) | Operator capability conversation | Accepted (execution added by 0030) |
| [0030](0030-executable-operator-tool-commands.md) | Executable operator tool commands | Accepted |
| [0031](0031-outbound-whatsapp-native-presentation.md) | Outbound WhatsApp-native presentation | Accepted |
| [0032](0032-pre-opening-lesson-research.md) | Pre-opening lesson research | Accepted |
| [0033](0033-observation-action-architecture.md) | Observation-action architecture for the WhatsApp tutor | Accepted (target rebuild; implementation path in `docs/redesign/`) |
| [0034](0034-redesign-flag-dependency-semantics.md) | Redesign flag dependency semantics | Accepted (clarifies 0033 contract §14) |
| [0035](0035-typed-observation-persistence.md) | Typed observation and trace persistence | Accepted (Phase 1 store and gate) |
| [0036](0036-clean-cutover-and-legacy-retirement.md) | Clean cutover and legacy retirement | Accepted (amends Phases 2–7; schema v5) |
| [0037](0037-typed-state-and-approval-persistence.md) | Typed state and approval persistence | Accepted (typed repository, migration 0006, bound approvals) |
| [0038](0038-moderation-target-binding.md) | Moderation target binding | Accepted (current-turn opaque targets, bound mutations) |
| [0039](0039-typed-evidence-envelope.md) | Typed evidence envelope | Accepted (binder evidence travels with each observed event) |
