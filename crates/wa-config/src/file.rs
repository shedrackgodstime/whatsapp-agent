//! File/env config adapter with hot reload.
//!
//! SSH edits to `config/config.toml` are picked up without restarting the
//! service. Only events for that exact file trigger a reload; sibling files do
//! not. Unknown keys fail closed because `Settings` uses
//! `#[serde(deny_unknown_fields)]`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::error::ConfigError;
use async_trait::async_trait;
use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{Mutex as AsyncMutex, watch};
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::ports::ConfigProvider;

#[derive(Debug)]
pub struct FileConfigProvider {
    current: Arc<RwLock<Settings>>,
    tx: watch::Sender<Settings>,
    // The receiver is shared across `changed()` calls so each notification is
    // marked seen exactly once. Cloning it per call would replay every change.
    rx: AsyncMutex<watch::Receiver<Settings>>,
    _watcher: Mutex<RecommendedWatcher>,
}

// `notify::RecommendedWatcher` is Send but not Sync on every platform; keeping it
// behind a Mutex makes the provider usable as `Arc<dyn ConfigProvider>`.
use std::sync::Mutex;

/// Only mutations can change settings. Access events are emitted when the
/// reload reads the file, so accepting them would create a reload loop.
fn is_content_event(kind: &notify::event::EventKind) -> bool {
    kind.is_create() || kind.is_modify() || kind.is_remove()
}

impl FileConfigProvider {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        // Watch an absolute path so notify events can be filtered to this file.
        // Other files in the config directory (backups, logs) must not reload us.
        let path = path
            .as_ref()
            .canonicalize()
            .map_err(|err| ConfigError::Watch(err.to_string()))?;
        let initial = Self::read(&path)?;
        let current = Arc::new(RwLock::new(initial.clone()));
        let (tx, rx) = watch::channel(initial);

        let watch_path = path.clone();
        let shared = Arc::clone(&current);
        let watcher_tx = tx.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let event = match event {
                    Ok(event) => event,
                    Err(err) => {
                        tracing::warn!(%err, "config watch error");
                        return;
                    }
                };
                if !event.paths.contains(&watch_path) {
                    return;
                }
                // A reload reads the file, which emits Access events. Treating
                // those as changes makes the watcher reload itself forever.
                if !is_content_event(&event.kind) {
                    return;
                }
                match Self::read(&watch_path) {
                    Ok(next) => {
                        let changed = match shared.read() {
                            Ok(guard) => *guard != next,
                            Err(err) => {
                                tracing::warn!(%err, "config lock poisoned");
                                return;
                            }
                        };
                        if !changed {
                            return;
                        }
                        match shared.write() {
                            Ok(mut guard) => *guard = next.clone(),
                            Err(err) => {
                                tracing::warn!(%err, "config lock poisoned");
                                return;
                            }
                        }
                        let _ = watcher_tx.send(next);
                        tracing::info!("config reloaded from disk");
                    }
                    Err(err) => tracing::warn!(%err, "ignoring invalid config edit"),
                }
            })
            .map_err(|err| ConfigError::Watch(err.to_string()))?;

        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        watcher
            .watch(dir, RecursiveMode::NonRecursive)
            .map_err(|err| ConfigError::Watch(err.to_string()))?;

        Ok(Self {
            current,
            tx,
            rx: AsyncMutex::new(rx),
            _watcher: Mutex::new(watcher),
        })
    }

    fn read(path: &Path) -> Result<Settings, ConfigError> {
        let figment = Figment::from(Serialized::defaults(Settings::default()))
            .merge(Toml::file(path))
            .merge(Env::prefixed("WA_CFG_").global());
        let settings: Settings = figment
            .extract()
            .map_err(|err| ConfigError::Read(err.to_string()))?;
        settings
            .validate()
            .map_err(|err| ConfigError::Read(err.to_string()))?;
        Ok(settings)
    }

    /// Exposed for tests and the admin API: force a reload from disk.
    pub fn reload(&self) -> Result<(), ConfigError> {
        let path: PathBuf = std::env::var("WA_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("config/config.toml"));
        let next = Self::read(&path)?;
        *self.current.write().expect("config lock") = next.clone();
        let _ = self.tx.send(next);
        Ok(())
    }
}

#[async_trait]
impl ConfigProvider for FileConfigProvider {
    fn snapshot(&self) -> Settings {
        self.current.read().expect("config lock").clone()
    }

    async fn changed(&self) -> PortResult<Settings> {
        let mut rx = self.rx.lock().await;
        rx.changed().await.map_err(|_| PortErrorMessage::closed())?;
        Ok(rx.borrow().clone())
    }
}

// Small helper so the closure above stays readable without importing PortError
// into a nested scope unnecessarily.
struct PortErrorMessage;
impl PortErrorMessage {
    fn closed() -> wa_domain::PortError {
        wa_domain::PortError::Cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate() {
        let settings = Settings::default();
        settings.validate().expect("defaults are valid");
    }

    #[test]
    fn only_content_events_trigger_reload() {
        use notify::event::{AccessKind, CreateKind, DataChange, EventKind, ModifyKind};

        assert!(!is_content_event(&EventKind::Access(AccessKind::Read)));
        assert!(is_content_event(&EventKind::Create(CreateKind::File)));
        assert!(is_content_event(&EventKind::Modify(ModifyKind::Data(
            DataChange::Any
        ))));
    }
}
