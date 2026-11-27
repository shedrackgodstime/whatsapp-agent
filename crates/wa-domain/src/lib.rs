//! Pure domain for `whatsapp-agent`.
//!
//! Dependency rule: this crate imports no framework, no database driver, no HTTP
//! server, no LLM SDK, and no WhatsApp library. CI verifies that mechanically.

pub mod config;
pub mod error;
pub mod fakes;
pub mod model;
pub mod observation;
pub mod policy;
pub mod ports;
pub mod presentation;

pub use error::{DomainError, DomainResult, PortError, PortResult};
