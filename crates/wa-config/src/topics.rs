//! Trusted lesson-plan adapter.
//!
//! `topics.json` is operator-authored data. It is loaded into state at startup
//! and never derived from group messages. A topic may carry a human-readable
//! `scheduled_for` timestamp; when it is due the scheduler hands the topic to
//! the lesson writer, which composes the tutorial with the model.
//!
//! Both the RFC 3339 date form and the epoch-seconds form are accepted, so an
//! existing plan keeps loading while operators migrate.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use wa_domain::PortResult;
use wa_domain::error::PortError;
use wa_domain::model::{Cadence, ChatId, SkillId, Timestamp, Topic, TopicStatus};
use wa_domain::ports::TopicSource;

const TOPIC_SCHEMA_VERSION: u32 = 1;
const MAX_FILE_CHARS: usize = 64_000;
const MAX_TOPICS: usize = 200;
const MAX_BRIEF_CHARS: usize = 2_000;
/// A dated topic is a one-off lesson by default. Recurring plans can opt out
/// explicitly with `"one_shot": false`.
const DEFAULT_CADENCE_SECS: u64 = 86_400;

#[derive(Debug, Clone)]
pub struct FileTopicSource {
    root: PathBuf,
}

impl FileTopicSource {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicFile {
    schema_version: u32,
    topics: Vec<TopicEntry>,
}

/// One operator row. `brief` is preferred; `body` is the original spelling.
/// Exactly one of `scheduled_for` and `next_due` must supply the first cursor.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicEntry {
    id: String,
    chat: String,
    title: String,
    #[serde(default)]
    brief: Option<String>,
    #[serde(default)]
    body: Option<String>,
    /// RFC 3339, for example `2026-11-27T07:30:00+01:00`.
    #[serde(default)]
    scheduled_for: Option<String>,
    /// Epoch seconds cursor.
    #[serde(default)]
    next_due: Option<i64>,
    #[serde(default)]
    cadence: Option<Cadence>,
    #[serde(default)]
    status: Option<TopicStatus>,
    #[serde(default)]
    one_shot: Option<bool>,
}

impl TopicEntry {
    fn into_topic(self) -> PortResult<Topic> {
        let brief = self
            .brief
            .or(self.body)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                PortError::Invalid(format!("topic {} has no brief/body", self.id.trim()))
            })?;
        if brief.chars().count() > MAX_BRIEF_CHARS {
            return Err(PortError::Invalid(format!(
                "topic {} brief exceeds {MAX_BRIEF_CHARS} characters",
                self.id.trim()
            )));
        }

        let scheduled = match (self.scheduled_for.as_deref(), self.next_due) {
            (Some(text), _) => Some(parse_scheduled_for(text)?),
            (None, Some(epoch)) => Some(Timestamp::from_secs(epoch)),
            (None, None) => None,
        };
        let next_due = scheduled.unwrap_or(Timestamp::from_secs(0));
        let dated = scheduled.is_some();
        let one_shot = self.one_shot.unwrap_or(dated);

        Ok(Topic {
            id: SkillId::try_new(self.id)
                .map_err(|err| PortError::Invalid(format!("topic id: {err}")))?,
            chat: ChatId::try_new(self.chat)
                .map_err(|err| PortError::Invalid(format!("topic chat: {err}")))?,
            title: self.title,
            body: brief,
            cadence: self
                .cadence
                .unwrap_or(Cadence::Seconds(DEFAULT_CADENCE_SECS)),
            next_due,
            status: self.status.unwrap_or_default(),
            one_shot,
        })
    }
}

fn parse_scheduled_for(text: &str) -> PortResult<Timestamp> {
    let parsed = OffsetDateTime::parse(text.trim(), &Rfc3339).map_err(|err| {
        PortError::Invalid(format!(
            "invalid scheduled_for {text:?}; use RFC 3339 such as 2026-11-27T07:30:00+01:00 ({err})"
        ))
    })?;
    Ok(Timestamp::from_secs(parsed.unix_timestamp()))
}

impl TopicSource for FileTopicSource {
    fn load(&self) -> PortResult<Vec<Topic>> {
        let path = self.root.join("topics.json");
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path).map_err(|err| {
            PortError::Unavailable(format!("cannot read {}: {err}", path.display()))
        })?;
        if raw.chars().count() > MAX_FILE_CHARS {
            return Err(PortError::Invalid(format!(
                "{} exceeds {MAX_FILE_CHARS} characters",
                path.display()
            )));
        }
        let file: TopicFile = serde_json::from_str(&raw)
            .map_err(|err| PortError::Invalid(format!("invalid topics.json: {err}")))?;
        if file.schema_version != TOPIC_SCHEMA_VERSION {
            return Err(PortError::Invalid(format!(
                "unsupported topics schema version {}; expected {}",
                file.schema_version, TOPIC_SCHEMA_VERSION
            )));
        }
        if file.topics.len() > MAX_TOPICS {
            return Err(PortError::Invalid(format!(
                "topics.json has more than {MAX_TOPICS} topics"
            )));
        }

        let mut ids = HashSet::new();
        let mut topics = Vec::with_capacity(file.topics.len());
        for entry in file.topics {
            let topic = entry.into_topic()?;
            topic
                .validate()
                .map_err(|err| PortError::Invalid(err.to_string()))?;
            if !ids.insert(topic.id.clone()) {
                return Err(PortError::Invalid(format!(
                    "duplicate topic id {}",
                    topic.id
                )));
            }
            topics.push(topic);
        }
        Ok(topics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wa-topics-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn loads_a_valid_epoch_topic_file() {
        let root = temp_root("valid");
        fs::write(
            root.join("topics.json"),
            r#"{
                "schema_version": 1,
                "topics": [{
                    "id": "physics-kinematics",
                    "chat": "group@g.us",
                    "title": "Physics",
                    "body": "One lesson",
                    "cadence": { "Seconds": 86400 },
                    "next_due": 0,
                    "status": "Pending"
                }]
            }"#,
        )
        .expect("write topics");
        let topics = FileTopicSource::new(&root).load().expect("load");
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].id.as_str(), "physics-kinematics");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn loads_a_dated_brief_and_defaults_to_one_shot() {
        let root = temp_root("dated");
        fs::write(
            root.join("topics.json"),
            r#"{
                "schema_version": 1,
                "topics": [{
                    "id": "transport",
                    "chat": "group@g.us",
                    "title": "Transport in Plants",
                    "brief": "Teach xylem and phloem, then ask one question.",
                    "scheduled_for": "2026-11-27T07:30:00+01:00"
                }]
            }"#,
        )
        .expect("write topics");
        let topics = FileTopicSource::new(&root).load().expect("load");
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].next_due.as_secs(), 1_795_761_000);
        assert!(topics[0].one_shot);
        assert_eq!(
            topics[0].body,
            "Teach xylem and phloem, then ask one question."
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_unknown_schema_duplicate_ids_and_bad_dates() {
        let root = temp_root("bad-schema");
        fs::write(
            root.join("topics.json"),
            r#"{"schema_version": 9, "topics": []}"#,
        )
        .expect("write topics");
        assert!(FileTopicSource::new(&root).load().is_err());

        let root = temp_root("duplicate");
        fs::write(
            root.join("topics.json"),
            r#"{
                "schema_version": 1,
                "topics": [
                    {"id":"same","chat":"a@g.us","title":"A","brief":"A","next_due":0},
                    {"id":"same","chat":"b@g.us","title":"B","brief":"B","next_due":0}
                ]
            }"#,
        )
        .expect("write topics");
        assert!(FileTopicSource::new(&root).load().is_err());

        let root = temp_root("bad-date");
        fs::write(
            root.join("topics.json"),
            r#"{
                "schema_version": 1,
                "topics": [{
                    "id":"bad","chat":"a@g.us","title":"A","brief":"A",
                    "scheduled_for":"tomorrow morning"
                }]
            }"#,
        )
        .expect("write topics");
        assert!(FileTopicSource::new(&root).load().is_err());
        let _ = fs::remove_dir_all(root);
    }
}
