//! App-level defaults and changeable runtime settings.
//!
//! Put values here when you want one place to tweak app behavior without
//! hunting through multiple files.

#[allow(unused_imports)]
pub use whatsapp_agent_core::config::{
    DB_DIR, DEFAULT_CONTROL_DB, DEFAULT_ENV_FILE, DEFAULT_WHATSAPP_SESSION_DB,
    default_account_session_db,
};

/// How often the scheduler checks for due tutorials.
pub const SCHEDULER_POLL_SECS: u64 = 15;

/// How often the channel watchdog checks for reconnects.
pub const WATCHDOG_POLL_SECS: u64 = 15;

/// Graceful shutdown timeout before forcing exit.
pub const SHUTDOWN_TIMEOUT_SECS: u64 = 5;
