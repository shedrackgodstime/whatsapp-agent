# Vision, Mission & Core Principles

## Why This Project Exists

We teach **JAMB** students across groups and broadcast channels (Sciences, Arts, Use of English, etc.) on a recurring schedule. When human tutors are unavailable or busy, classes stall and students drift away.

**Goal:** Build an always-on, smart, human-like AI tutor that can step in seamlessly—running scheduled tutorials, answering student questions in context, quizzing learners, and keeping groups active naturally.

---

## Non-Negotiable Principles

1. **WhatsApp Is Only Channel #1**
   - Although the repository is currently named `whatsapp-agent`, WhatsApp is only the first transport adapter. A second platform/surface will be added later.
   - Neither `core` nor the `agent` may depend on WhatsApp types, JIDs, or protocol details.

2. **Strict, Thin, Flexible Abstractions (Ports & Adapters)**
   - **Core** owns domain models, validation, and use cases behind narrow traits (`ControlStore`, `ChangeNotifier`, and future `Channel`, `LlmProvider`, `Tool`).
   - **Adapters** (`cli`, `api`, `store-sqlite`, and future `channel-whatsapp`) are paper-thin translators with zero business logic.
   - `core` never knows *who* triggered an update (CLI, HTTP API, or tests) or *where* state is stored.

3. **Allowlist-Only Safety (Groups & Channels Only — Never DMs)**
   - Direct messages (DMs) are **explicitly out of scope and unsafe** for this use case.
   - Only explicitly registered **Groups** and **Channels** (`RoomKind::Group | RoomKind::Channel`) are ever processed. Any message from an unregistered chat or DM is dropped at the boundary before reaching the agent.

4. **Human-Like Presence**
   - A group tutor should not spam or sound robotic. It must know when to **stay silent**, split long explanations into natural chat-sized messages, and pace responses like a real teacher.

---

## Roadmap

- **Phase 0 — Workspace Foundation** *(Done)*: Cargo workspace (`core`, `cli`, `api`, `app`) with strict crate boundaries.
- **Phase 1 — Control Plane & SQLite Store** *(Done)*: `Provider`, `Model`, `Skill`, `Topic`, and `Room` management backed by embedded SQLite (`crates/store-sqlite`) and exposed via CLI + REST API.
- **Phase 2 — Tutor Agent Brain (`crates/agent`)** *(Next)*: `LlmProvider` abstraction, `Tool` loop, `ContextBuilder`, gatekeeping (`stay_silent`), and room-scoped memory.
- **Phase 3 — Channel Port & WhatsApp Adapter (`crates/channel`, `crates/channel-whatsapp`)**: Generic messaging port + Rust WhatsApp multi-device adapter, enforcing the registered-rooms-only allowlist.
- **Phase 4 — Orchestrator & Scheduler**: Wiring `Channel` ↔ `Agent` ↔ `Scheduler` (timed tutorials in *N* minutes) + live hot-reload via `ChangeNotifier`.

---

## Further Reading

- [Architecture & Crate Boundaries](architecture.md)
- [Tutor Agent Design](agent-design.md)
