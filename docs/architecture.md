# System Architecture & Crate Boundaries

## Workspace Layout

```mermaid
flowchart LR
    CLI["crates/cli (clap)"] --> Core["crates/core (ControlService + Ports)"]
    API["crates/api (axum)"] --> Core
    Core -->|ControlStore| SQLite["crates/store-sqlite (sqlx)"]
    App["crates/app (composition root)"] --> CLI
    App --> API
    App --> SQLite
    App --> Core

    Orch["crates/orchestrator (planned)"] --> Core
    Orch --> Agent["crates/agent (planned)"]
    Orch --> Chan["crates/channel (planned)"]
    WA["crates/channel-whatsapp (planned)"] --> Chan
    App -.-> Orch
    App -.-> WA
```

## Crate Responsibilities & Dependency Rules

| Crate | Status | Responsibility | Forbidden Dependencies |
| :--- | :--- | :--- | :--- |
| `crates/core` | Implemented | Domain types (`Provider`, `Model`, `Skill`, `Topic`, `Room`), `CoreError`, `ControlStore` & `ChangeNotifier` ports, `ControlService` | `clap`, `axum`, `sqlx`, LLM HTTP clients, WhatsApp crates |
| `crates/store-sqlite` | Implemented | Embedded SQLite (`sqlx` WAL mode, `foreign_keys = ON`) implementing `ControlStore` | `cli`, `api`, `agent`, `channel` |
| `crates/cli` | Implemented | Thin `clap` CLI adapter (`status`, `provider`, `model`, `skill`, `topic`, `room`, `serve`) | `api`, `store-sqlite`, business logic |
| `crates/api` | Implemented | Thin `axum` REST adapter (`/health`, `/api/v1/*`) mapping `CoreError` to HTTP status codes | `cli`, `store-sqlite`, business logic |
| `crates/app` | Implemented | Binary composition root (`whatsapp-agent`) wiring concrete adapters into `ControlService` | Business logic |
| `crates/agent` | Planned | `LlmProvider` port, `Tool` trait, `ContextBuilder`, bounded ReAct loop | `cli`, `api`, `sqlx`, WhatsApp crates |
| `crates/channel` | Planned | Transport-agnostic `Channel` port (`InboundMessage`, `OutboundMessage`, `RoomId`) | WhatsApp crates, `agent` |
| `crates/channel-whatsapp` | Planned | WhatsApp Web/multi-device implementation of `Channel` | `agent`, `cli`, `api` |

---

## Configuration & Hot-Reload Flow

- **Single Source of Truth:** Embedded SQLite (`db/whatsapp-agent.db` by default, configurable via `--db`).
- **Mutation Flow:**
  1. CLI or HTTP API parses input and calls `ControlService`.
  2. `ControlService` validates domain invariants (e.g., non-empty IDs, `RoomKind` is `Group` or `Channel`).
  3. `ControlStore` persists the change to SQLite.
  4. `ChangeNotifier` emits a `ControlChangeEvent` (`ProvidersUpdated`, `ModelsUpdated`, `SkillsUpdated`, `TopicsUpdated`, `RoomsUpdated`).
  5. When the live bot runtime is active, the orchestrator/agent reacts to `ChangeNotifier` and reloads without restarting.
