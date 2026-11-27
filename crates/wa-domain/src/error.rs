//! Errors owned by the domain. Adapters map their own errors into `PortError`.

use thiserror::Error;

/// Validation failures for domain values.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("invalid {kind}: {value:?}")]
    InvalidId { kind: &'static str, value: String },

    #[error("text must not be empty")]
    EmptyText,

    #[error("schema version {found} is not supported (expected {expected})")]
    UnsupportedSchema { found: u32, expected: u32 },

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
}

pub type DomainResult<T> = Result<T, DomainError>;

/// The only error type that may cross a port boundary.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PortError {
    #[error("backend error: {0}")]
    Backend(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("operation cancelled")]
    Cancelled,
}

pub type PortResult<T> = Result<T, PortError>;
