//! Errors owned by the LLM adapter. Nothing here crosses a domain port.

use thiserror::Error;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LlmError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("provider {0} is not configured")]
    UnknownProvider(String),
    #[error("model {0} is not in the router")]
    UnknownModel(String),
    #[error("missing API key in environment variable {var}")]
    MissingKey { var: String },
    #[error("unsupported provider kind: {0}")]
    UnsupportedProvider(String),
    #[error("provider call failed: {0}")]
    Provider(String),
    #[error("invalid model response: {0}")]
    InvalidResponse(String),
}
