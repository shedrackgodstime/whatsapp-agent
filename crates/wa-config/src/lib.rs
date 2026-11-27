//! `ConfigProvider` adapters.

pub mod error;

#[cfg(feature = "file")]
pub mod file;
pub mod secrets;
#[cfg(feature = "file")]
pub mod skills;
#[cfg(feature = "file")]
pub mod topics;

#[cfg(feature = "file")]
pub use file::FileConfigProvider;
pub use secrets::EnvSecrets;
#[cfg(feature = "file")]
pub use skills::FileSkillSource;
#[cfg(feature = "file")]
pub use topics::FileTopicSource;
