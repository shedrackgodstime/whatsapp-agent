//! Typed configuration owned by the domain.
//!
//! `wa-config` produces this value; no other crate reads raw files or env vars.

use serde::{Deserialize, Serialize};

use crate::model::TaskKind;

/// Bumped to 4 when the typed redesign phase flags landed.
pub const CURRENT_SCHEMA_VERSION: u32 = 4;

/// One rollout gate per redesign phase (ADR-0033, ADR-0034).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedesignPhase {
    #[default]
    Legacy,
    Shadow,
    Active,
}

impl RedesignPhase {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    pub fn is_legacy(self) -> bool {
        matches!(self, Self::Legacy)
    }
}

/// Side-effect-free phase flags plus the bounded bare-ping perception grammar.
/// These are local config / authenticated admin values only; WhatsApp text can
/// never change them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedesignSettings {
    #[serde(default)]
    pub observation: RedesignPhase,
    #[serde(default)]
    pub memory: RedesignPhase,
    #[serde(default)]
    pub actions: RedesignPhase,
    #[serde(default)]
    pub driver: RedesignPhase,
    #[serde(default)]
    pub trace: RedesignPhase,
    #[serde(default = "default_fresh_line_window_secs")]
    pub presence_fresh_line_window_secs: u32,
    #[serde(default = "default_presence_confidence_threshold")]
    pub presence_ping_confidence_threshold: u8,
}

fn default_fresh_line_window_secs() -> u32 {
    900
}

fn default_presence_confidence_threshold() -> u8 {
    80
}

impl Default for RedesignSettings {
    fn default() -> Self {
        Self {
            observation: RedesignPhase::Legacy,
            memory: RedesignPhase::Legacy,
            actions: RedesignPhase::Legacy,
            driver: RedesignPhase::Legacy,
            trace: RedesignPhase::Legacy,
            presence_fresh_line_window_secs: default_fresh_line_window_secs(),
            presence_ping_confidence_threshold: default_presence_confidence_threshold(),
        }
    }
}

impl RedesignSettings {
    /// Phases in dependency order. Earlier entries are foundations for later ones.
    pub fn phases(&self) -> [RedesignPhase; 5] {
        [
            self.observation,
            self.memory,
            self.actions,
            self.driver,
            self.trace,
        ]
    }

    /// `active` requires all earlier phases `active`; `shadow` has no side
    /// effect and may run ahead. See ADR-0034.
    pub fn validate(&self) -> Result<(), crate::error::DomainError> {
        if self.presence_fresh_line_window_secs == 0 {
            return Err(crate::error::DomainError::InvalidConfig(
                "redesign.presence_fresh_line_window_secs must be greater than zero".to_owned(),
            ));
        }
        if self.presence_ping_confidence_threshold > 100 {
            return Err(crate::error::DomainError::InvalidConfig(
                "redesign.presence_ping_confidence_threshold must be 0..=100".to_owned(),
            ));
        }
        for (index, phase) in self.phases().into_iter().enumerate() {
            if phase.is_active()
                && self.phases()[..index]
                    .iter()
                    .any(|earlier| !earlier.is_active())
            {
                return Err(crate::error::DomainError::InvalidConfig(format!(
                    "redesign phase {index} is active but an earlier phase is not"
                )));
            }
        }
        Ok(())
    }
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRoute {
    pub task: TaskKind,
    pub model: String,
    #[serde(default)]
    pub fallback: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_messages_per_minute: u32,
    pub max_tool_calls_per_turn: u8,
    #[serde(default)]
    pub require_approval: Vec<String>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_messages_per_minute: 20,
            max_tool_calls_per_turn: 4,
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
    /// Typed redesign gates. Defaults to all legacy so adding the field does
    /// not change live behavior.
    #[serde(default)]
    pub redesign: RedesignSettings,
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
            redesign: RedesignSettings::default(),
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
        self.redesign.validate()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_all_legacy() {
        let redesign = RedesignSettings::default();
        assert!(redesign.phases().iter().all(|phase| phase.is_legacy()));
        redesign.validate().expect("legacy defaults are valid");
    }

    #[test]
    fn shadow_may_run_ahead_of_earlier_phases() {
        let redesign = RedesignSettings {
            driver: RedesignPhase::Shadow,
            trace: RedesignPhase::Shadow,
            ..Default::default()
        };
        redesign
            .validate()
            .expect("shadow is side-effect free and may run ahead");
    }

    #[test]
    fn active_requires_all_earlier_phases_active() {
        let mut redesign = RedesignSettings {
            memory: RedesignPhase::Active,
            ..Default::default()
        };
        assert!(redesign.validate().is_err());

        redesign.observation = RedesignPhase::Active;
        redesign
            .validate()
            .expect("observation then memory active is valid");
    }

    #[test]
    fn presence_config_is_bounded() {
        let mut redesign = RedesignSettings {
            presence_ping_confidence_threshold: 101,
            ..Default::default()
        };
        assert!(redesign.validate().is_err());

        redesign.presence_ping_confidence_threshold = 80;
        redesign.presence_fresh_line_window_secs = 0;
        assert!(redesign.validate().is_err());
    }
}
