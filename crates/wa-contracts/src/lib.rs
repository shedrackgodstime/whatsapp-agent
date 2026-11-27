//! Adapter conformance suite for the typed redesign.
//!
//! Every adapter crate calls these functions from its own tests. A new adapter is
//! not "done" until it passes the same checks as the in-memory reference.

use wa_domain::model::MessageId;
use wa_domain::ports::{ConfigProvider, SkillSource, TopicSource};

pub mod observation;

pub use observation::observation_store_contract;

/// Trusted instruction sources must return usable, named skills.
pub async fn skill_source_contract<S: SkillSource>(source: &S) {
    let skills = source.load().expect("load skills");
    assert!(!skills.is_empty(), "at least one skill is expected");
    for skill in skills {
        assert!(
            !skill.id.as_str().trim().is_empty(),
            "skill id must not be blank"
        );
        assert!(
            !skill.body.trim().is_empty(),
            "skill body must not be blank"
        );
    }
}

/// Lesson plans must be valid and bound to a real destination chat.
pub async fn topic_source_contract<S: TopicSource>(source: &S) {
    let topics = source.load().expect("load topics");
    assert!(!topics.is_empty(), "at least one topic is expected");
    for topic in topics {
        topic.validate().expect("topic must be valid");
        assert!(
            !topic.chat.as_str().trim().is_empty(),
            "topic chat is required"
        );
    }
}

/// Config providers must produce a validated snapshot.
pub async fn config_contract<C: ConfigProvider>(provider: &C) {
    let settings = provider.snapshot();
    settings.validate().expect("config must validate");
    assert_eq!(
        settings.schema_version,
        wa_domain::config::CURRENT_SCHEMA_VERSION
    );
}

/// Small helper for adapters that need a canonical message id in assertions.
pub fn contract_message_id() -> MessageId {
    MessageId::try_new("contract-message").expect("valid")
}
