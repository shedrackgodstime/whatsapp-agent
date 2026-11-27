#![cfg(feature = "file")]

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use wa_config::{FileConfigProvider, FileSkillSource, FileTopicSource};
use wa_contracts::{config_contract, skill_source_contract, topic_source_contract};
use wa_domain::ports::{ConfigProvider, SkillSource, TopicSource};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_config() -> std::path::PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wa-config-{nanos}-{unique}"));
    fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("config.toml");
    fs::write(
        &path,
        "schema_version = 4\ndefault_model = \"echo\"\ncontrol_senders = [\"2348106356842\"]\n\n[limits]\nmax_messages_per_minute = 20\nmax_tool_calls_per_turn = 4\n\n[admin]\nbind = \"127.0.0.1:8081\"\ntoken_env = \"WA_ADMIN_TOKEN\"\n\n[whatsapp]\ndb_path = \"var/whatsapp.db\"\n",
    )
    .expect("write config");
    path
}

#[tokio::test]
async fn file_provider_passes_contract() {
    let path = temp_config();
    let provider = FileConfigProvider::load(&path).expect("load config");
    config_contract(&provider).await;
    assert_eq!(provider.snapshot().default_model, "echo");
    assert_eq!(provider.snapshot().control_senders, ["2348106356842"]);
}

#[tokio::test]
async fn file_skill_source_passes_contract() {
    let dir = temp_config().parent().expect("parent").to_path_buf();
    let skill_dir = dir.join("skills/demo");
    fs::create_dir_all(&skill_dir).expect("skill dir");
    fs::write(dir.join("AGENTS.md"), "Global rules.\n").expect("agents");
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nid: demo\nname: Demo\ndescription: A test skill\n---\n\nDo one thing.\n",
    )
    .expect("skill");

    let source = FileSkillSource::new(&dir);
    skill_source_contract(&source).await;
    let skills = source.load().expect("load skills");
    assert!(
        skills
            .iter()
            .any(|skill| skill.id.as_str() == "global-instructions")
    );
    assert!(skills.iter().any(|skill| skill.id.as_str() == "demo"));

    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn file_topic_source_passes_contract() {
    let dir = temp_config().parent().expect("parent").to_path_buf();
    fs::write(
        dir.join("topics.json"),
        r#"{
            "schema_version": 1,
            "topics": [{
                "id": "lesson-one",
                "chat": "group@g.us",
                "title": "Lesson one",
                "body": "Stored lesson body.",
                "cadence": { "Seconds": 3600 },
                "next_due": 0,
                "status": "Pending"
            }]
        }"#,
    )
    .expect("topics");

    let source = FileTopicSource::new(&dir);
    topic_source_contract(&source).await;
    let topics = source.load().expect("load topics");
    assert_eq!(topics[0].chat.as_str(), "group@g.us");

    let _ = fs::remove_dir_all(dir);
}
