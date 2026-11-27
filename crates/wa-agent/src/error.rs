use thiserror::Error;
use wa_domain::PortError;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AgentError {
    #[error("adapter port failed: {0}")]
    Port(#[from] PortError),
}
