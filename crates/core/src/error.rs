use thiserror::Error;

/// Transport-agnostic errors returned by the control-plane core.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("resource not found: {0}")]
    NotFound(String),

    #[error("resource already exists: {0}")]
    AlreadyExists(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("storage error: {0}")]
    Storage(String),
}
