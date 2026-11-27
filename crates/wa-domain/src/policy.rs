//! Pure policy helpers. No IO, no async, no external services.
//!
//! Trusted identity and configuration decide these answers. Group text is data
//! and can never select a chat, a target, a model route, or an approval.

use crate::config::Settings;
use crate::model::{ChatId, ModelId};

/// One bounded payload for an exact operator command. It keeps a group-visible
/// reply and any research query safely small even from the trusted sender.
pub const CHAT_TOOL_ARG_MAX_CHARS: usize = 1000;

/// Match a transport-verified sender against the configured operator identities.
/// This is pure identity comparison; it never reads message text.
pub fn sender_matches_control(sender: &str, settings: &Settings) -> bool {
    settings
        .control_senders
        .iter()
        .any(|allowed| phone_identity(allowed) == phone_identity(sender))
}

/// Live WhatsApp senders arrive as `234...@s.whatsapp.net`; operator config may
/// use the shorter phone number. Compare only the phone part, never a display
/// name or a message body.
fn phone_identity(value: &str) -> &str {
    value.split_once('@').map_or(value, |(left, _)| left)
}

/// The primary model is the first configured route, with `default_model` as the
/// safety fallback. This is a pure function of trusted settings.
pub fn model_for(settings: &Settings) -> ModelId {
    settings
        .routes
        .first()
        .and_then(|route| ModelId::try_new(route.model.clone()).ok())
        .or_else(|| ModelId::try_new(settings.default_model.clone()).ok())
        .unwrap_or_else(|| ModelId::try_new("echo").expect("literal is valid"))
}

/// The provider-qualified part of a model string (`groq:openai/gpt-oss-120b`).
/// A bare model name uses the `openai` provider when present, else the first one.
pub fn provider_for_model<'a>(
    model: &ModelId,
    settings: &'a Settings,
) -> Option<&'a crate::config::ProviderConfig> {
    match model.as_str().split_once(':') {
        Some((provider, _)) => settings.providers.iter().find(|item| item.id == provider),
        None => settings
            .providers
            .iter()
            .find(|item| item.id == "openai")
            .or_else(|| settings.providers.first()),
    }
}

/// The provider-independent part of a model string.
pub fn model_name(model: &ModelId) -> &str {
    model
        .as_str()
        .split_once(':')
        .map_or(model.as_str(), |(_, name)| name)
}

/// Sending a tutor reply can be held behind operator policy. The model never
/// sees this flag; the use case applies it after the turn outcome is validated.
pub fn reply_requires_approval(settings: &Settings) -> bool {
    settings
        .limits
        .require_approval
        .iter()
        .any(|tool| tool == "send_message")
}

pub fn is_chat_allowed(chat: &ChatId, settings: &Settings) -> bool {
    settings.allowed_chats.is_empty()
        || settings
            .allowed_chats
            .iter()
            .any(|allowed| allowed == chat.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ProviderConfig, ProviderKind};

    fn control_settings() -> Settings {
        Settings {
            control_senders: vec!["2348106356842".to_owned()],
            ..Settings::default()
        }
    }

    #[test]
    fn operator_sender_matches_the_full_jid_form() {
        let settings = control_settings();
        assert!(sender_matches_control(
            "2348106356842@s.whatsapp.net",
            &settings
        ));
        assert!(sender_matches_control("2348106356842", &settings));
        assert!(!sender_matches_control(
            "2349122627494@s.whatsapp.net",
            &settings
        ));
    }

    #[test]
    fn chat_allowlist_is_exact() {
        let settings = Settings {
            allowed_chats: vec!["120363414161396572@g.us".into()],
            ..Settings::default()
        };
        let chat = ChatId::try_new("120363414161396572@g.us").expect("valid");
        let other = ChatId::try_new("120363414161396573@g.us").expect("valid");
        assert!(is_chat_allowed(&chat, &settings));
        assert!(!is_chat_allowed(&other, &settings));
        assert!(is_chat_allowed(&other, &Settings::default()));
    }

    #[test]
    fn primary_model_is_the_first_ordered_route() {
        let settings = Settings {
            default_model: "fallback:model".into(),
            routes: vec![
                crate::config::ModelRoute {
                    model: "primary:model".into(),
                    fallback: vec!["secondary:model".into()],
                },
                crate::config::ModelRoute {
                    model: "ignored:model".into(),
                    fallback: Vec::new(),
                },
            ],
            ..Settings::default()
        };
        assert_eq!(model_for(&settings).as_str(), "primary:model");
        assert_eq!(model_for(&Settings::default()).as_str(), "echo");
    }

    #[test]
    fn reply_approval_comes_only_from_config() {
        assert!(!reply_requires_approval(&Settings::default()));
        let settings = Settings {
            limits: crate::config::Limits {
                require_approval: vec!["send_message".into()],
                ..crate::config::Limits::default()
            },
            ..Settings::default()
        };
        assert!(reply_requires_approval(&settings));
    }

    #[test]
    fn provider_routes_are_split_deterministically() {
        let settings = Settings {
            providers: vec![
                ProviderConfig {
                    id: "openai".into(),
                    kind: ProviderKind::OpenAiCompatible,
                    api_key_env: "OPENAI_API_KEY".into(),
                    base_url: None,
                },
                ProviderConfig {
                    id: "groq".into(),
                    kind: ProviderKind::OpenAiCompatible,
                    api_key_env: "GROQ_API_KEY".into(),
                    base_url: Some("https://api.groq.com/openai/v1".into()),
                },
            ],
            ..Settings::default()
        };
        let routed = ModelId::try_new("groq:openai/gpt-oss-120b").expect("valid");
        assert_eq!(model_name(&routed), "openai/gpt-oss-120b");
        assert_eq!(
            provider_for_model(&routed, &settings).map(|provider| provider.id.as_str()),
            Some("groq")
        );
        assert_eq!(
            provider_for_model(
                &ModelId::try_new("llama-3.3-70b").expect("valid"),
                &settings
            )
            .map(|provider| provider.id.as_str()),
            Some("openai")
        );
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn slash_qualified_model_names_route_without_loss() {
        let settings = Settings {
            providers: vec![ProviderConfig {
                id: "nvidia".into(),
                kind: ProviderKind::OpenAiCompatible,
                api_key_env: "NVIDIA_API_KEY".into(),
                base_url: Some("https://integrate.api.nvidia.com/v1".into()),
            }],
            ..Settings::default()
        };
        let model = ModelId::try_new("nvidia:nvidia/nemotron-3.5-bolt-e4b").expect("valid");
        assert_eq!(model_name(&model), "nvidia/nemotron-3.5-bolt-e4b");
        assert_eq!(
            provider_for_model(&model, &settings).map(|provider| provider.id.as_str()),
            Some("nvidia")
        );
        assert!(settings.validate().is_ok());
    }
}
