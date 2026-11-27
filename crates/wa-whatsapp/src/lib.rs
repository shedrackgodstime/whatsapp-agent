//! Transport adapters.
//!
//! This is the ONLY crate that will import `whatsrust`. When that adapter lands,
//! no other crate changes — that is the whole point of the boundary.

#[cfg(feature = "dry-run")]
pub mod dry_run;

#[cfg(feature = "live")]
pub mod live;
#[cfg(feature = "live")]
pub mod observation;

#[cfg(feature = "dry-run")]
pub use dry_run::DryRunTransport;

#[cfg(feature = "live")]
pub use live::WhatsAppTransport;
#[cfg(feature = "live")]
pub use observation::{ObservationBinder, ObservationMapper};
