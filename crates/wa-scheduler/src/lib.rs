//! `ScheduleSink` adapters.

#[cfg(feature = "interval")]
pub mod interval;
pub mod topics;

#[cfg(feature = "interval")]
pub use interval::IntervalScheduler;
pub use topics::{TopicScheduler, validate_topics};
