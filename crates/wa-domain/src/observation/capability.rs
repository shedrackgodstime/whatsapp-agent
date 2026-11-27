//! Single typed capability source for the redesign.
//!
//! `CapabilityView` is derived from the same tool catalog and policy functions
//! the live path uses. Nothing here reads group text, and nothing here grants a
//! capability that the validator does not enforce.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ActionKind, CapabilityView, Emoji, EvidenceRef};
use crate::config::Settings;
use crate::model::REACTION_EMOJI_ALLOWLIST;
use crate::policy::reply_requires_approval;

/// The typed tool surface whose flags make up the capability revision. The
/// descriptions live with the parser in `super::control`; only these stable ids
/// are part of the registry digest.
const CAPABILITY_TOOL_IDS: [&str; 7] = [
    "web_search",
    "fetch_url",
    "reply_to_message",
    "react_to_message",
    "ask_question",
    "mark_topic_complete",
    "request_moderation",
];

/// Typed registry shared by perception, the capability answer, and validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityRegistry {
    view: CapabilityView,
    revision: String,
    allowlist: Vec<String>,
}

impl CapabilityRegistry {
    /// Build from trusted local configuration only. `generation` is the
    /// process/boot generation used for opaque refs.
    pub fn new(settings: &Settings, generation: u64) -> Self {
        let allowlist: Vec<String> = REACTION_EMOJI_ALLOWLIST
            .iter()
            .map(|emoji| (*emoji).to_owned())
            .collect();
        let revision = registry_revision(settings);
        let digest = Sha256::digest(revision.as_bytes());
        let mut approval_required = vec![ActionKind::ModerateRevoke, ActionKind::ModerateRemove];
        if reply_requires_approval(settings) {
            approval_required.insert(0, ActionKind::Reply);
        }
        let view = CapabilityView {
            can_reply: true,
            can_react: true,
            allowed_emojis: allowlist
                .iter()
                .filter_map(|emoji| Emoji::try_new(emoji.clone(), &allowlist))
                .collect(),
            can_research: true,
            can_ask_question: true,
            can_complete_topic: true,
            can_request_moderation: true,
            approval_required,
            proof_refs: Vec::new(),
            source_ref: EvidenceRef::from_digest(generation, &digest),
            version: format!("{}:{}", settings.schema_version, revision),
        };
        Self {
            view,
            revision,
            allowlist,
        }
    }

    pub fn view(&self) -> &CapabilityView {
        &self.view
    }

    /// SHA-256 of the canonical sorted-tool JSON. It changes on config reload
    /// only when the typed tool surface changes.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn version(&self) -> &str {
        &self.view.version
    }

    pub fn emoji(&self, raw: &str) -> Option<Emoji> {
        Emoji::try_new(raw, &self.allowlist)
    }
}

fn registry_revision(settings: &Settings) -> String {
    let mut tools: Vec<Value> = CAPABILITY_TOOL_IDS
        .iter()
        .map(|tool_id| {
            let flags = match *tool_id {
                "web_search" | "fetch_url" => json!({"research": true, "evidence_only": true}),
                "reply_to_message" => {
                    json!({"reply": true, "approval": reply_requires_approval(settings)})
                }
                "react_to_message" => json!({"react": true, "allowlist": true}),
                "ask_question" => json!({"ask": true}),
                "mark_topic_complete" => json!({"complete": true}),
                "request_moderation" => {
                    json!({"warn": true, "destructive_requires_approval": true})
                }
                _ => json!({"unknown_tool": false}),
            };
            json!({
                "tool_id": tool_id,
                "schema_version": settings.schema_version,
                "capability_flags": flags,
            })
        })
        .collect();
    tools.sort_by(|left, right| {
        left["tool_id"]
            .as_str()
            .unwrap_or_default()
            .cmp(right["tool_id"].as_str().unwrap_or_default())
    });
    hex(Sha256::digest(
        serde_json::to_vec(&tools).unwrap_or_default(),
    ))
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(bytes.as_ref().len() * 2);
    for byte in bytes.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_is_stable_for_the_same_settings() {
        let settings = Settings::default();
        let left = CapabilityRegistry::new(&settings, 1);
        let right = CapabilityRegistry::new(&settings, 1);
        assert_eq!(left.revision(), right.revision());
        assert_eq!(left.version(), right.version());
        assert!(left.version().starts_with("5:"));
    }

    #[test]
    fn approval_membership_is_canonical() {
        let settings = Settings::default();
        let registry = CapabilityRegistry::new(&settings, 1);
        assert_eq!(
            registry.view().approval_required,
            vec![ActionKind::ModerateRevoke, ActionKind::ModerateRemove]
        );
        assert!(registry.emoji("👍").is_some());
        assert!(registry.emoji("🚀").is_none());
    }
}
