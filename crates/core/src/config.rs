//! Centralized defaults for values that are likely to change.
//!
//! Update this file when changing storage layout, default paths, or other
//! shared runtime defaults so the rest of the codebase stays in sync.

/// Directory for runtime databases and local config.
pub const DB_DIR: &str = "db";

/// Default control-plane SQLite database path.
pub const DEFAULT_CONTROL_DB: &str = "db/whatsapp-agent.db";

/// Default WhatsApp session SQLite database path for the primary account.
pub const DEFAULT_WHATSAPP_SESSION_DB: &str = "db/whatsapp-session.db";

/// Default root-level environment file.
pub const DEFAULT_ENV_FILE: &str = ".env";

/// Default per-account WhatsApp session DB path.
pub fn default_account_session_db(account_id: &str) -> String {
    format!("{DB_DIR}/whatsapp-session-{account_id}.db")
}
