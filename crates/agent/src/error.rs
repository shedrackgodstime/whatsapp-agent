use thiserror::Error;
use whatsapp_agent_core::CoreError;

/// Errors produced by the tutor agent runtime.
#[derive(Debug, Error)]
pub enum AgentError {
    #[error("core error: {0}")]
    Core(#[from] CoreError),

    #[error("room '{0}' is not registered")]
    RoomNotFound(String),

    #[error("room '{0}' is currently disabled")]
    RoomDisabled(String),

    #[error("channel '{0}' is currently disabled")]
    ChannelDisabled(String),

    #[error("topic '{0}' is not found or disabled")]
    TopicUnavailable(String),

    #[error("no enabled model configured in control plane")]
    NoModelConfigured,

    #[error("llm error: {0}")]
    Llm(String),

    #[error("tool error: {0}")]
    Tool(String),

    #[error("agent exceeded max reasoning steps ({0})")]
    MaxStepsReached(usize),
}
