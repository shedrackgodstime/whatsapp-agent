//! `TutorDriver` implementations.
//!
//! The port lives in `wa-domain`; this crate is the only place that knows how a
//! model call is actually performed. Adding Anthropic/Gemini/Ollama is a new
//! module here plus a config route — nothing outside this crate changes.
//!
//! Offline echo/rule drivers answer deterministically. The rig-backed driver
//! keeps every provider detail inside this crate and returns intent only: no
//! chat, message, approval, or persistence field ever comes from model output.

pub mod echo;
pub mod rule;

#[cfg(feature = "rig")]
pub mod error;
#[cfg(feature = "rig")]
pub mod rig_adapter;
#[cfg(feature = "rig")]
pub mod web;

pub use echo::EchoReasoner;
pub use rule::RuleReasoner;

#[cfg(feature = "rig")]
pub use error::LlmError;
#[cfg(feature = "rig")]
pub use rig_adapter::{CompletionPort, MAX_REPLY_CHARS, RigReasoner, RigRouter};
#[cfg(feature = "rig")]
pub use web::{DisabledTools, ToolExecutor, WebTools};
