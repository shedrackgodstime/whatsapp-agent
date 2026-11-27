//! One bounded model turn through the real provider path.
//! No WhatsApp transport is involved and no message is sent.
//! Run from the repository root with a key in `.env`:
//!   cargo run -p wa-app --example provider_smoke

use std::path::Path;
use std::time::Duration;

use wa_config::{EnvSecrets, FileConfigProvider};
use wa_domain::config::Settings;
use wa_domain::model::Timestamp;
use wa_domain::observation::{
    AnswerContentKind, AuthorityLevel, CapabilityView, EvidenceRef, LabeledEvidence, LabeledText,
    OpaqueRef, Provenance, SourceKind, TrustLabel, WorkingSet,
};
use wa_domain::ports::{ConfigProvider, ContentComposer, SecretReader};
use wa_llm::RigModelAdapter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let config = FileConfigProvider::load(Path::new("config/config.toml"))?;
    let settings: Settings = config.snapshot();
    let secrets = EnvSecrets::with_dotenv(Path::new(".env"));
    let composer = RigModelAdapter::from_settings(&settings, &secrets as &dyn SecretReader)?;

    let evidence_ref = EvidenceRef::new(1, 1);
    let request = wa_domain::ports::CompositionRequest {
        kind: AnswerContentKind::Explanation,
        working_set: WorkingSet {
            observations: Vec::new(),
            events: Vec::new(),
            active_topic: None,
            open_question: None,
            evidence: vec![evidence_ref.clone()],
            referent: None,
            capability: CapabilityView {
                can_reply: true,
                can_react: true,
                allowed_emojis: Vec::new(),
                can_research: true,
                can_ask_question: true,
                can_complete_topic: true,
                can_request_moderation: true,
                approval_required: Vec::new(),
                proof_refs: Vec::new(),
                source_ref: EvidenceRef::new(1, 0),
                version: "5:smoke".to_owned(),
            },
            discourse: None,
        },
        evidence: vec![LabeledEvidence {
            excerpt: LabeledText::new(
                "Give the class a one-line greeting about photosynthesis.",
                TrustLabel::ControlCommand,
                OpaqueRef::Evidence(evidence_ref),
            ),
            provenance: Provenance {
                source_kind: SourceKind::ControlParser,
                fetched_at: Timestamp::from_secs(1),
                topic_ref: None,
                authority: AuthorityLevel::Authoritative,
            },
            confidence: 100,
        }],
        skills: Vec::new(),
        settings,
    };

    let text = tokio::time::timeout(Duration::from_secs(45), composer.compose(&request))
        .await
        .map_err(|_| anyhow::anyhow!("provider call timed out after 45s"))??;
    println!("provider returned: {:?}", text.value);
    Ok(())
}
