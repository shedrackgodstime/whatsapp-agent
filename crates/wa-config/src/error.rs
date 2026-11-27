use thiserror::Error;

/// Errors owned by the config adapter. `figment::Error` never leaves this crate.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfigError {
    #[error("config read/validation failed: {0}")]
    Read(String),
    #[error("config watch failed: {0}")]
    Watch(String),
}
