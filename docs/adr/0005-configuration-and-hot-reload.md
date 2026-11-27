# 0005 — Configuration and hot reload

- Status: Accepted
- Date: 2026-11-26

## Context

Operators edit config over SSH on the VPS. Restarting the service for every edit
is acceptable but slow; silent bad edits are dangerous.

## Decision

- `wa-domain::config::Settings` is the only config type.
- `figment` merges defaults → `config/config.toml` → `WA_CFG_` env overrides.
- `#[serde(deny_unknown_fields)]` plus `schema_version` validation: bad edits fail
  closed and the previous snapshot remains active.
- `notify` watches the config directory; changes publish through a tokio watch
  channel and an SSE event.
- Secrets are never in config files; only the env var *name* is stored.
- Schema v2 adds typed `[[providers]]` (`id`, `kind`, `api_key_env`, optional
  `base_url`) and provider-qualified model routes. v1 files are rejected.
- Schema v3 adds `[whatsapp]` with the live bridge's `db_path`, `bridge_id`,
  `pair_phone`, `device_name`, `allowed_numbers`, send pacing, reconnect/drain
  timeouts, `skip_history_sync`, and `auto_mark_read`. v2 files are rejected.
- Runtime secrets (provider keys, admin token) are resolved through the domain
  `SecretReader` port by `wa-config::EnvSecrets`; no other adapter reads env vars.
  For a configured name `NAME`, `NAME_FILE` is checked first and points at a
  root-only file. An unreadable file yields no secret rather than falling back
  to the plain variable, so a broken permission setting cannot silently weaken
  the admin or provider boundary.
- Local development may keep values in a gitignored `.env` (`KEY=VALUE`) in the
  working directory. `EnvSecrets` reads it through the same port, and real
  process variables always win. `.env.example` is the tracked template; on the
  VPS the systemd `EnvironmentFile` supplies the same names, so no dotenv
  parsing happens in a deployment. No env vars are mutated: the reader consults
  an in-memory map instead, which also avoids unsafe `set_var` under Rust 2024.
- `notify` watches the config directory but reloads only when the configured
  file itself changes, so sibling backups and logs are ignored.
- A reload also rebuilds the reasoner from the new routes and credentials and
  swaps it behind a stable `Arc` handle (`wa-app::HotReasoner`). Model routing and
  key changes therefore take effect without a restart; in-flight decisions keep
  their original adapter. A config with no usable keys swaps to the offline rule
  reasoner rather than leaving a stale wired model active. `EnvSecrets` re-reads
the local `.env` on the same reload so development key edits apply without a
restart; real process variables keep precedence and only change on restart.

## Consequences

- Adding a config key requires a schema bump in a minor release.
- Two config providers exist: `FileConfigProvider` (live) and `FixedConfig`
  (tests). No other crate reads files or env directly.
