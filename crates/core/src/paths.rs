//! Backward-compatible path exports.
//!
//! Prefer [`crate::config`] for shared defaults.

pub use crate::config::{
    DB_DIR, DEFAULT_CONTROL_DB, DEFAULT_ENV_FILE, DEFAULT_WHATSAPP_SESSION_DB,
    default_account_session_db,
};
