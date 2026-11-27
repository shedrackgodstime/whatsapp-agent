//! Typed model adapters.
//!
//! The ports live in `wa-domain`; this crate is the only place that knows how a
//! model call is actually performed. Adding Anthropic/Gemini/Ollama is a new
//! module here plus a config route — nothing outside this crate changes.
//!
//! Every adapter implements only content-producing ports: `ContentComposer`,
//! `ResearchRunner` and `LessonComposer`. Action kind, targets, approvals,
//! fingerprints and bridge operations belong to authority code and never appear
//! in a prompt or a typed result from this crate. Offline adapters are fully
//! deterministic; the rig adapter keeps provider details behind a fakeable seam.

pub mod echo;
pub mod rule;

mod sanitize;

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
pub use rig_adapter::{CompletionPort, MAX_REPLY_CHARS, RigModelAdapter, RigRouter};
#[cfg(feature = "rig")]
pub use web::{DisabledTools, ToolExecutor, WebTools};
