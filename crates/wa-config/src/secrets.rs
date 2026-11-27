//! The only adapter allowed to read process environment variables, local
//! dotenv files, or secret files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use wa_domain::ports::SecretReader;

/// Resolves a secret by the environment-variable name stored in `Settings`.
///
/// `<NAME>_FILE` wins over `<NAME>` and points at a root-only file containing
/// the value. If the file variable is set but the file cannot be read, the
/// secret is unavailable — there is no silent fallback to a weaker source.
///
/// A local `.env` file may supply values for development. The real process
/// environment always wins, so a systemd `EnvironmentFile` or an explicitly
/// exported variable is never overridden by a stray file in the working
/// directory.
///
/// The dotenv snapshot can be refreshed with `reload`, so an SSH edit to the
/// local development file takes effect on the next config reload. On the VPS
/// process variables win, so an `EnvironmentFile` still requires a restart.
#[derive(Debug)]
pub struct EnvSecrets {
    dotenv_path: Option<PathBuf>,
    dotenv: RwLock<HashMap<String, String>>,
}

impl Default for EnvSecrets {
    fn default() -> Self {
        Self {
            dotenv_path: None,
            dotenv: RwLock::new(HashMap::new()),
        }
    }
}

impl EnvSecrets {
    /// Build a reader with no dotenv file.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a reader that also consults a dotenv-style `KEY=VALUE` file.
    /// A missing or unreadable file simply contributes no values.
    pub fn with_dotenv(path: &Path) -> Self {
        Self {
            dotenv_path: Some(path.to_path_buf()),
            dotenv: RwLock::new(parse_dotenv(path)),
        }
    }

    /// Re-read the dotenv file. Process variables are untouched, and a missing
    /// or partially written file contributes no values until the next reload.
    pub fn reload(&self) {
        let Some(path) = &self.dotenv_path else {
            return;
        };
        let values = parse_dotenv(path);
        match self.dotenv.write() {
            Ok(mut guard) => *guard = values,
            Err(_) => tracing::warn!("dotenv lock poisoned; keeping previous values"),
        }
    }

    fn lookup(&self, key: &str) -> Option<String> {
        std::env::var(key)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.dotenv
                    .read()
                    .ok()?
                    .get(key)
                    .cloned()
                    .filter(|value| !value.trim().is_empty())
            })
    }
}

/// Minimal `KEY=VALUE` parser: blank lines and `#` comments are ignored, an
/// optional `export ` prefix is accepted, and matching single or double quotes
/// around a value are removed. Values are not shell-expanded or interpolated.
fn parse_dotenv(path: &Path) -> HashMap<String, String> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut values = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            continue;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .or_else(|| {
                value
                    .strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''))
            })
            .unwrap_or(value);
        if !unquoted.is_empty() {
            values.insert(key.to_owned(), unquoted.to_owned());
        }
    }
    values
}

fn from_file(path: &str) -> Option<String> {
    if path.trim().is_empty() {
        return None;
    }
    std::fs::read_to_string(Path::new(path))
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn resolve(name: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    if let Some(path) = lookup(&format!("{name}_FILE")) {
        return from_file(&path);
    }
    lookup(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl SecretReader for EnvSecrets {
    fn read(&self, name: &str) -> Option<String> {
        resolve(name, |key| self.lookup(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn secret_path(label: &str) -> std::path::PathBuf {
        let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("wa-secret-{label}-{}-{seq}", std::process::id()))
    }

    #[test]
    fn missing_variable_is_not_a_secret() {
        assert_eq!(resolve("MISSING", |_| None), None);
        assert_eq!(resolve(" ", |_| None), None);
    }

    #[test]
    fn file_secret_wins_and_is_trimmed() {
        let path = secret_path("valid");
        fs::write(&path, "  file-token\n").expect("write secret file");
        let path = path.to_string_lossy().into_owned();
        let resolved = resolve("TOKEN", |key| match key {
            "TOKEN_FILE" => Some(path.clone()),
            "TOKEN" => Some("env-token".to_owned()),
            _ => None,
        });
        assert_eq!(resolved.as_deref(), Some("file-token"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn unreadable_file_fails_closed_without_env_fallback() {
        let path = secret_path("missing");
        let _ = fs::remove_file(&path);
        let path = path.to_string_lossy().into_owned();
        let resolved = resolve("TOKEN", |key| match key {
            "TOKEN_FILE" => Some(path.clone()),
            "TOKEN" => Some("env-token".to_owned()),
            _ => None,
        });
        assert_eq!(resolved, None);
    }

    #[test]
    fn plain_variable_is_trimmed_and_rejects_empty() {
        let resolved = resolve("TOKEN", |key| match key {
            "TOKEN" => Some("  value\n".to_owned()),
            _ => None,
        });
        assert_eq!(resolved.as_deref(), Some("value"));
        assert_eq!(
            resolve("TOKEN", |key| match key {
                "TOKEN" => Some("   ".to_owned()),
                _ => None,
            }),
            None
        );
    }

    #[test]
    fn dotenv_file_is_parsed_with_quotes_and_comments() {
        let path = secret_path("dotenv");
        fs::write(
            &path,
            "# operator comment\nTOKEN=\"quoted value\"\nexport OTHER='second'\nBAD LINE\nEMPTY=\n",
        )
        .expect("write dotenv file");
        let parsed = parse_dotenv(&path);
        assert_eq!(
            parsed.get("TOKEN").map(String::as_str),
            Some("quoted value")
        );
        assert_eq!(parsed.get("OTHER").map(String::as_str), Some("second"));
        assert!(!parsed.contains_key("EMPTY"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_dotenv_contributes_no_values() {
        let path = secret_path("absent-dotenv");
        let _ = fs::remove_file(&path);
        assert!(parse_dotenv(&path).is_empty());
    }

    #[test]
    fn dotenv_values_are_visible_to_the_secret_reader() {
        let name = format!(
            "WA_TEST_DOTENV_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let path = secret_path("visible-dotenv");
        fs::write(&path, format!("{name}=dotenv-value\n")).expect("write dotenv");
        let secrets = EnvSecrets::with_dotenv(&path);
        assert_eq!(secrets.read(&name).as_deref(), Some("dotenv-value"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reloading_dotenv_picks_up_new_values() {
        let name = format!(
            "WA_TEST_DOTENV_RELOAD_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let path = secret_path("reload-dotenv");
        fs::write(&path, format!("{name}=first\n")).expect("write dotenv");
        let secrets = EnvSecrets::with_dotenv(&path);
        assert_eq!(secrets.read(&name).as_deref(), Some("first"));

        fs::write(&path, format!("{name}=second\n")).expect("rewrite dotenv");
        secrets.reload();
        assert_eq!(secrets.read(&name).as_deref(), Some("second"));

        fs::write(&path, "OTHER=value\n").expect("remove key");
        secrets.reload();
        assert_eq!(secrets.read(&name), None);
        let _ = fs::remove_file(path);
    }
}
