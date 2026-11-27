//! Typed configuration owned by the domain.
//!
//! `wa-config` produces this value; no other crate reads raw files or env vars.

use serde::{Deserialize, Serialize};

/// Schema v5 is the clean cutover: one typed path and one trusted kill switch
/// replace the retired flags (ADR-0036).
pub const CURRENT_SCHEMA_VERSION: u32 = 5;

fn default_tutor_enabled() -> bool {
    true
}

fn default_fresh_line_window_secs() -> u32 {
    900
}

fn default_presence_confidence_threshold() -> u8 {
    80
}

/// How a provider's completion endpoint speaks. Only OpenAI-compatible chat is
/// supported today; the enum is non-exhaustive so Anthropic/native providers can
/// be added without changing callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ProviderKind {
    OpenAiCompatible,
}

/// A provider definition. The credential itself is never in config: only the
/// name of the environment variable that holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// Short id used in model strings: `groq:openai/gpt-oss-120b`.
    pub id: String,
    pub kind: ProviderKind,
    pub api_key_env: String,
    /// Defaults to the provider's public endpoint when omitted.
    #[serde(default)]
    pub base_url: Option<String>,
}

/// An ordered model candidate. The first route is primary; fallbacks are tried
/// in configured order. No route is selected by chat text (ADR-0041).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRoute {
    pub model: String,
    #[serde(default)]
    pub fallback: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_messages_per_minute: u32,
    #[serde(default)]
    pub require_approval: Vec<String>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_messages_per_minute: 20,
            require_approval: vec![
                "revoke_message".into(),
                "remove_participants".into(),
                "change_membership".into(),
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminSettings {
    pub bind: String,
    pub token_env: String,
}

impl Default for AdminSettings {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8081".into(),
            token_env: "WA_ADMIN_TOKEN".into(),
        }
    }
}

/// Settings for the live WhatsApp bridge. All values are plain data; conversion
/// into bridge-specific types happens only inside `wa-whatsapp`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WhatsAppSettings {
    /// SQLite session/outbound-queue file. Relative paths use the service cwd.
    pub db_path: String,
    #[serde(default)]
    pub bridge_id: String,
    #[serde(default)]
    pub pair_phone: Option<String>,
    #[serde(default)]
    pub device_name: String,
    /// Digits-only phone numbers the bridge admits before domain screening.
    #[serde(default)]
    pub allowed_numbers: Vec<String>,
    #[serde(default)]
    pub min_send_interval_ms: u64,
    #[serde(default)]
    pub send_burst: u32,
    #[serde(default)]
    pub max_reconnect_delay_secs: u64,
    #[serde(default)]
    pub drain_timeout_secs: u64,
    #[serde(default = "default_skip_history_sync")]
    pub skip_history_sync: bool,
    #[serde(default = "default_auto_mark_read")]
    pub auto_mark_read: bool,
}

fn default_skip_history_sync() -> bool {
    true
}

fn default_auto_mark_read() -> bool {
    true
}

impl Default for WhatsAppSettings {
    fn default() -> Self {
        Self {
            db_path: "var/whatsapp.db".into(),
            bridge_id: "whatsapp-agent".into(),
            pair_phone: None,
            device_name: "whatsapp-agent".into(),
            allowed_numbers: Vec::new(),
            min_send_interval_ms: 400,
            send_burst: 5,
            max_reconnect_delay_secs: 60,
            drain_timeout_secs: 10,
            skip_history_sync: default_skip_history_sync(),
            auto_mark_read: default_auto_mark_read(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub schema_version: u32,
    #[serde(default)]
    pub allowed_chats: Vec<String>,
    /// Senders allowed to invoke deterministic chat control commands. Entries
    /// may be phone numbers or full WhatsApp JIDs; matching ignores the `@`
    /// suffix so the live sender mapping keeps working. Empty disables chat
    /// control. Defaults to empty so older config files stay valid.
    #[serde(default)]
    pub control_senders: Vec<String>,
    pub default_model: String,
    #[serde(default)]
    pub routes: Vec<ModelRoute>,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub admin: AdminSettings,
    #[serde(default)]
    pub whatsapp: WhatsAppSettings,
    /// The only trusted kill switch. False denies outbound side effects; it
    /// has no fallback path. WhatsApp chat cannot change this value.
    #[serde(default = "default_tutor_enabled")]
    pub tutor_enabled: bool,
    #[serde(default = "default_fresh_line_window_secs")]
    pub presence_fresh_line_window_secs: u32,
    #[serde(default = "default_presence_confidence_threshold")]
    pub presence_ping_confidence_threshold: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            allowed_chats: Vec::new(),
            control_senders: Vec::new(),
            default_model: "echo".into(),
            routes: Vec::new(),
            providers: Vec::new(),
            limits: Limits::default(),
            admin: AdminSettings::default(),
            whatsapp: WhatsAppSettings::default(),
            tutor_enabled: default_tutor_enabled(),
            presence_fresh_line_window_secs: default_fresh_line_window_secs(),
            presence_ping_confidence_threshold: default_presence_confidence_threshold(),
        }
    }
}

impl Settings {
    /// Called by the config adapter after deserialization. Unknown fields already
    /// fail at parse time because of `deny_unknown_fields`.
    pub fn validate(&self) -> Result<(), crate::error::DomainError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(crate::error::DomainError::UnsupportedSchema {
                found: self.schema_version,
                expected: CURRENT_SCHEMA_VERSION,
            });
        }
        for sender in &self.control_senders {
            if sender.trim().is_empty() || sender.chars().any(char::is_whitespace) {
                return Err(crate::error::DomainError::InvalidConfig(
                    "control_senders entries must not be empty or contain whitespace".to_owned(),
                ));
            }
        }
        for route in &self.routes {
            if route.model.trim().is_empty()
                || route.fallback.iter().any(|model| model.trim().is_empty())
            {
                return Err(crate::error::DomainError::InvalidConfig(
                    "route model and fallback entries must not be empty".to_owned(),
                ));
            }
        }
        let mut ids = std::collections::HashSet::new();
        for provider in &self.providers {
            if provider.id.trim().is_empty() || provider.api_key_env.trim().is_empty() {
                return Err(crate::error::DomainError::InvalidConfig(
                    "provider id and api_key_env must not be empty".to_owned(),
                ));
            }
            if !ids.insert(provider.id.as_str()) {
                return Err(crate::error::DomainError::InvalidConfig(format!(
                    "duplicate provider id: {}",
                    provider.id
                )));
            }
        }
        let wa = &self.whatsapp;
        if wa.db_path.trim().is_empty()
            || wa.bridge_id.trim().is_empty()
            || wa.device_name.trim().is_empty()
        {
            return Err(crate::error::DomainError::InvalidConfig(
                "whatsapp.db_path, bridge_id and device_name must not be empty".to_owned(),
            ));
        }
        if wa.send_burst == 0 || wa.max_reconnect_delay_secs == 0 || wa.drain_timeout_secs == 0 {
            return Err(crate::error::DomainError::InvalidConfig(
                "whatsapp timing settings must be greater than zero".to_owned(),
            ));
        }
        if self.presence_fresh_line_window_secs == 0 {
            return Err(crate::error::DomainError::InvalidConfig(
                "presence_fresh_line_window_secs must be greater than zero".to_owned(),
            ));
        }
        if self.presence_ping_confidence_threshold > 100 {
            return Err(crate::error::DomainError::InvalidConfig(
                "presence_ping_confidence_threshold must be 0..=100".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_the_one_typed_path() {
        let settings = Settings::default();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(settings.tutor_enabled);
        settings.validate().expect("v5 defaults are valid");
    }

    #[test]
    fn presence_config_is_bounded() {
        let high_threshold = Settings {
            presence_ping_confidence_threshold: 101,
            ..Settings::default()
        };
        assert!(high_threshold.validate().is_err());

        let zero_window = Settings {
            presence_ping_confidence_threshold: 80,
            presence_fresh_line_window_secs: 0,
            ..Settings::default()
        };
        assert!(zero_window.validate().is_err());
    }

    #[test]
    fn schema_v5_rejects_unknown_tables() {
        let value = serde_json::json!({
            "schema_version": 5,
            "default_model": "echo",
            "tutor_enabled": true,
            "unknown_table": { "mode": "enabled" }
        });
        let parsed: Result<Settings, _> = serde_json::from_value(value);
        assert!(parsed.is_err(), "unknown table must be rejected");
    }
}
