use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use whatsapp_agent_core::{
    AgentConfig, ControlStatus, ControlStore, CoreError, MessageRole, Model, NewRoomMessage,
    Provider, Room, RoomKind, RoomMemoryStore, RoomMessage, RoomSession, SessionMode, Skill,
    Topic,
};

/// Embedded SQLite implementation of `ControlStore`.
#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Connects to an embedded SQLite database (or `:memory:` for tests) and ensures schema exists.
    pub async fn connect(path: &str) -> Result<Self, CoreError> {
        let (options, max_conns) = if path == ":memory:" {
            let opts = SqliteConnectOptions::from_str("sqlite::memory:")
                .map_err(map_sqlx_err)?
                .pragma("foreign_keys", "ON");
            (opts, 1)
        } else {
            if let Some(parent) = Path::new(path).parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)
                    .map_err(|e| CoreError::Storage(format!("failed to create db dir: {e}")))?;
            }
            let opts = SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .busy_timeout(Duration::from_secs(5))
                .pragma("foreign_keys", "ON");
            (opts, 5)
        };

        let pool = SqlitePoolOptions::new()
            .max_connections(max_conns)
            .connect_with(options)
            .await
            .map_err(map_sqlx_err)?;

        let store = Self { pool };
        store.init_schema().await?;
        Ok(store)
    }

    async fn init_schema(&self) -> Result<(), CoreError> {
        let ddl = r#"
            CREATE TABLE IF NOT EXISTS providers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                base_url TEXT,
                api_key_env TEXT,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS models (
                id TEXT PRIMARY KEY,
                provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE RESTRICT,
                model_name TEXT NOT NULL,
                display_name TEXT,
                is_default INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS skills (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                instructions TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS topics (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                subject TEXT NOT NULL,
                description TEXT NOT NULL,
                syllabus_notes TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS rooms (
                id TEXT PRIMARY KEY,
                channel TEXT NOT NULL,
                external_id TEXT NOT NULL,
                kind TEXT NOT NULL CHECK (kind IN ('group', 'channel')),
                name TEXT NOT NULL,
                subject_track TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                UNIQUE(channel, external_id)
            );

            CREATE TABLE IF NOT EXISTS room_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
                external_message_id TEXT,
                reply_to_message_id TEXT,
                reply_to_excerpt TEXT,
                sender_name TEXT NOT NULL,
                role TEXT NOT NULL CHECK (role IN ('student', 'assistant', 'system')),
                content TEXT NOT NULL,
                created_at_epoch_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_room_messages_room_id
                ON room_messages(room_id, id DESC);

            CREATE TABLE IF NOT EXISTS room_sessions (
                room_id TEXT PRIMARY KEY REFERENCES rooms(id) ON DELETE CASCADE,
                mode TEXT NOT NULL CHECK (mode IN ('idle', 'tutorial', 'quiz')),
                active_topic_id TEXT,
                state_note TEXT NOT NULL DEFAULT '',
                updated_at_epoch_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS agent_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                persona_instructions TEXT NOT NULL DEFAULT '',
                reply_footer TEXT,
                max_actions_per_turn INTEGER NOT NULL DEFAULT 3
            );
        "#;

        sqlx::raw_sql(ddl)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        // Idempotent column upgrades for existing local dev databases.
        for col in [
            "external_message_id TEXT",
            "reply_to_message_id TEXT",
            "reply_to_excerpt TEXT",
        ] {
            let _ = sqlx::query(&format!("ALTER TABLE room_messages ADD COLUMN {col}"))
                .execute(&self.pool)
                .await;
        }
        Ok(())
    }

    async fn delete_by_id(&self, table: &str, label: &str, id: &str) -> Result<(), CoreError> {
        let query = format!("DELETE FROM {table} WHERE id = ?");
        let res = sqlx::query(&query)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        if res.rows_affected() == 0 {
            return Err(CoreError::NotFound(format!("{label} '{id}'")));
        }
        Ok(())
    }
}

#[async_trait]
impl ControlStore for SqliteStore {
    async fn status(&self) -> Result<ControlStatus, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT
                (SELECT COUNT(*) FROM providers) AS providers,
                (SELECT COUNT(*) FROM models) AS models,
                (SELECT COUNT(*) FROM skills) AS skills,
                (SELECT COUNT(*) FROM topics) AS topics,
                (SELECT COUNT(*) FROM rooms) AS rooms
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(ControlStatus {
            providers: row.get::<i64, _>("providers") as usize,
            models: row.get::<i64, _>("models") as usize,
            skills: row.get::<i64, _>("skills") as usize,
            topics: row.get::<i64, _>("topics") as usize,
            rooms: row.get::<i64, _>("rooms") as usize,
        })
    }

    async fn list_providers(&self) -> Result<Vec<Provider>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, name, kind, base_url, api_key_env, enabled FROM providers ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(rows
            .into_iter()
            .map(|r| Provider {
                id: r.get("id"),
                name: r.get("name"),
                kind: r.get("kind"),
                base_url: r.get("base_url"),
                api_key_env: r.get("api_key_env"),
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_provider(&self, provider: Provider) -> Result<Provider, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO providers (id, name, kind, base_url, api_key_env, enabled)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                kind = excluded.kind,
                base_url = excluded.base_url,
                api_key_env = excluded.api_key_env,
                enabled = excluded.enabled
            "#,
        )
        .bind(&provider.id)
        .bind(&provider.name)
        .bind(&provider.kind)
        .bind(&provider.base_url)
        .bind(&provider.api_key_env)
        .bind(i64::from(provider.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(provider)
    }

    async fn delete_provider(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("providers", "provider", id).await
    }

    async fn list_models(&self) -> Result<Vec<Model>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, provider_id, model_name, display_name, is_default, enabled FROM models ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(rows
            .into_iter()
            .map(|r| Model {
                id: r.get("id"),
                provider_id: r.get("provider_id"),
                model_name: r.get("model_name"),
                display_name: r.get("display_name"),
                is_default: r.get::<i64, _>("is_default") != 0,
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_model(&self, model: Model) -> Result<Model, CoreError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;

        if model.is_default {
            sqlx::query("UPDATE models SET is_default = 0")
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
        }

        sqlx::query(
            r#"
            INSERT INTO models (id, provider_id, model_name, display_name, is_default, enabled)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                provider_id = excluded.provider_id,
                model_name = excluded.model_name,
                display_name = excluded.display_name,
                is_default = excluded.is_default,
                enabled = excluded.enabled
            "#,
        )
        .bind(&model.id)
        .bind(&model.provider_id)
        .bind(&model.model_name)
        .bind(&model.display_name)
        .bind(i64::from(model.is_default))
        .bind(i64::from(model.enabled))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_err)?;

        tx.commit().await.map_err(map_sqlx_err)?;
        Ok(model)
    }

    async fn delete_model(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("models", "model", id).await
    }

    async fn list_skills(&self) -> Result<Vec<Skill>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, name, description, instructions, enabled FROM skills ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(rows
            .into_iter()
            .map(|r| Skill {
                id: r.get("id"),
                name: r.get("name"),
                description: r.get("description"),
                instructions: r.get("instructions"),
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_skill(&self, skill: Skill) -> Result<Skill, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO skills (id, name, description, instructions, enabled)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                instructions = excluded.instructions,
                enabled = excluded.enabled
            "#,
        )
        .bind(&skill.id)
        .bind(&skill.name)
        .bind(&skill.description)
        .bind(&skill.instructions)
        .bind(i64::from(skill.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(skill)
    }

    async fn delete_skill(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("skills", "skill", id).await
    }

    async fn list_topics(&self) -> Result<Vec<Topic>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, name, subject, description, syllabus_notes, enabled FROM topics ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(rows
            .into_iter()
            .map(|r| Topic {
                id: r.get("id"),
                name: r.get("name"),
                subject: r.get("subject"),
                description: r.get("description"),
                syllabus_notes: r.get("syllabus_notes"),
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_topic(&self, topic: Topic) -> Result<Topic, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO topics (id, name, subject, description, syllabus_notes, enabled)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                subject = excluded.subject,
                description = excluded.description,
                syllabus_notes = excluded.syllabus_notes,
                enabled = excluded.enabled
            "#,
        )
        .bind(&topic.id)
        .bind(&topic.name)
        .bind(&topic.subject)
        .bind(&topic.description)
        .bind(&topic.syllabus_notes)
        .bind(i64::from(topic.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(topic)
    }

    async fn delete_topic(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("topics", "topic", id).await
    }

    async fn list_rooms(&self) -> Result<Vec<Room>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, channel, external_id, kind, name, subject_track, enabled FROM rooms ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.into_iter()
            .map(|r| {
                let kind_str: String = r.get("kind");
                let kind = parse_room_kind(&kind_str)?;
                Ok(Room {
                    id: r.get("id"),
                    channel: r.get("channel"),
                    external_id: r.get("external_id"),
                    kind,
                    name: r.get("name"),
                    subject_track: r.get("subject_track"),
                    enabled: r.get::<i64, _>("enabled") != 0,
                })
            })
            .collect()
    }

    async fn upsert_room(&self, room: Room) -> Result<Room, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO rooms (id, channel, external_id, kind, name, subject_track, enabled)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                channel = excluded.channel,
                external_id = excluded.external_id,
                kind = excluded.kind,
                name = excluded.name,
                subject_track = excluded.subject_track,
                enabled = excluded.enabled
            "#,
        )
        .bind(&room.id)
        .bind(&room.channel)
        .bind(&room.external_id)
        .bind(room.kind.as_str())
        .bind(&room.name)
        .bind(&room.subject_track)
        .bind(i64::from(room.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(room)
    }

    async fn delete_room(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("rooms", "room", id).await
    }

    async fn get_agent_config(&self) -> Result<AgentConfig, CoreError> {
        let row = sqlx::query(
            "SELECT persona_instructions, reply_footer, max_actions_per_turn FROM agent_config WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(match row {
            Some(r) => AgentConfig {
                persona_instructions: r.get("persona_instructions"),
                reply_footer: r.get("reply_footer"),
                max_actions_per_turn: r.get::<i64, _>("max_actions_per_turn").max(1) as usize,
            },
            None => AgentConfig::default(),
        })
    }

    async fn set_agent_config(&self, config: AgentConfig) -> Result<AgentConfig, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO agent_config (id, persona_instructions, reply_footer, max_actions_per_turn)
            VALUES (1, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                persona_instructions = excluded.persona_instructions,
                reply_footer = excluded.reply_footer,
                max_actions_per_turn = excluded.max_actions_per_turn
            "#,
        )
        .bind(&config.persona_instructions)
        .bind(&config.reply_footer)
        .bind(config.max_actions_per_turn as i64)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(config)
    }
}

#[async_trait]
impl RoomMemoryStore for SqliteStore {
    async fn append_room_message(&self, msg: NewRoomMessage) -> Result<RoomMessage, CoreError> {
        let res = sqlx::query(
            r#"
            INSERT INTO room_messages (
                room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                sender_name, role, content, created_at_epoch_ms
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&msg.room_id)
        .bind(&msg.external_message_id)
        .bind(&msg.reply_to_message_id)
        .bind(&msg.reply_to_excerpt)
        .bind(&msg.sender_name)
        .bind(msg.role.as_str())
        .bind(&msg.content)
        .bind(msg.created_at_epoch_ms)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(RoomMessage {
            id: res.last_insert_rowid(),
            room_id: msg.room_id,
            external_message_id: msg.external_message_id,
            reply_to_message_id: msg.reply_to_message_id,
            reply_to_excerpt: msg.reply_to_excerpt,
            sender_name: msg.sender_name,
            role: msg.role,
            content: msg.content,
            created_at_epoch_ms: msg.created_at_epoch_ms,
        })
    }

    async fn recent_room_messages(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<Vec<RoomMessage>, CoreError> {
        let rows = sqlx::query(
            r#"
            SELECT
                id, room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                sender_name, role, content, created_at_epoch_ms
            FROM room_messages
            WHERE room_id = ?
            ORDER BY id DESC
            LIMIT ?
            "#,
        )
        .bind(room_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        let mut messages = rows
            .into_iter()
            .map(|r| {
                let role_str: String = r.get("role");
                Ok(RoomMessage {
                    id: r.get("id"),
                    room_id: r.get("room_id"),
                    external_message_id: r.get("external_message_id"),
                    reply_to_message_id: r.get("reply_to_message_id"),
                    reply_to_excerpt: r.get("reply_to_excerpt"),
                    sender_name: r.get("sender_name"),
                    role: parse_message_role(&role_str)?,
                    content: r.get("content"),
                    created_at_epoch_ms: r.get("created_at_epoch_ms"),
                })
            })
            .collect::<Result<Vec<_>, CoreError>>()?;

        // Return in chronological order (oldest -> newest).
        messages.reverse();
        Ok(messages)
    }

    async fn get_room_session(&self, room_id: &str) -> Result<Option<RoomSession>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT room_id, mode, active_topic_id, state_note, updated_at_epoch_ms
            FROM room_sessions
            WHERE room_id = ?
            "#,
        )
        .bind(room_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        row.map(|r| {
            let mode_str: String = r.get("mode");
            Ok(RoomSession {
                room_id: r.get("room_id"),
                mode: parse_session_mode(&mode_str)?,
                active_topic_id: r.get("active_topic_id"),
                state_note: r.get("state_note"),
                updated_at_epoch_ms: r.get("updated_at_epoch_ms"),
            })
        })
        .transpose()
    }

    async fn upsert_room_session(&self, session: RoomSession) -> Result<RoomSession, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO room_sessions (room_id, mode, active_topic_id, state_note, updated_at_epoch_ms)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(room_id) DO UPDATE SET
                mode = excluded.mode,
                active_topic_id = excluded.active_topic_id,
                state_note = excluded.state_note,
                updated_at_epoch_ms = excluded.updated_at_epoch_ms
            "#,
        )
        .bind(&session.room_id)
        .bind(session.mode.as_str())
        .bind(&session.active_topic_id)
        .bind(&session.state_note)
        .bind(session.updated_at_epoch_ms)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(session)
    }
}

fn parse_message_role(raw: &str) -> Result<MessageRole, CoreError> {
    match raw {
        "student" => Ok(MessageRole::Student),
        "assistant" => Ok(MessageRole::Assistant),
        "system" => Ok(MessageRole::System),
        other => Err(CoreError::Storage(format!("unknown message role '{other}'"))),
    }
}

fn parse_session_mode(raw: &str) -> Result<SessionMode, CoreError> {
    match raw {
        "idle" => Ok(SessionMode::Idle),
        "tutorial" => Ok(SessionMode::Tutorial),
        "quiz" => Ok(SessionMode::Quiz),
        other => Err(CoreError::Storage(format!("unknown session mode '{other}'"))),
    }
}

fn parse_room_kind(raw: &str) -> Result<RoomKind, CoreError> {
    match raw {
        "group" => Ok(RoomKind::Group),
        "channel" => Ok(RoomKind::Channel),
        other => Err(CoreError::Storage(format!("unknown room kind '{other}'"))),
    }
}

fn map_sqlx_err(err: sqlx::Error) -> CoreError {
    if let sqlx::Error::Database(ref db_err) = err {
        let msg = db_err.message();
        if msg.contains("FOREIGN KEY constraint failed") {
            return CoreError::InvalidInput("referenced parent resource does not exist".into());
        }
        if msg.contains("UNIQUE constraint failed") {
            return CoreError::AlreadyExists(msg.to_string());
        }
    }
    CoreError::Storage(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crud_and_foreign_keys_work_in_memory() {
        let store = SqliteStore::connect(":memory:").await.unwrap();

        // Model without provider must fail foreign key check.
        let err = store
            .upsert_model(Model {
                id: "gpt4o".into(),
                provider_id: "missing".into(),
                model_name: "gpt-4o".into(),
                display_name: None,
                is_default: true,
                enabled: true,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput(_)));

        // Provider + Model + Room CRUD.
        store
            .upsert_provider(Provider {
                id: "openai".into(),
                name: "OpenAI".into(),
                kind: "openai".into(),
                base_url: None,
                api_key_env: Some("OPENAI_API_KEY".into()),
                enabled: true,
            })
            .await
            .unwrap();

        store
            .upsert_model(Model {
                id: "gpt4o".into(),
                provider_id: "openai".into(),
                model_name: "gpt-4o".into(),
                display_name: Some("GPT-4o".into()),
                is_default: true,
                enabled: true,
            })
            .await
            .unwrap();

        store
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "12345@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                enabled: true,
            })
            .await
            .unwrap();

        let status = store.status().await.unwrap();
        assert_eq!(status.providers, 1);
        assert_eq!(status.models, 1);
        assert_eq!(status.rooms, 1);

        store.delete_room("jamb-sci").await.unwrap();
        assert!(matches!(
            store.delete_room("jamb-sci").await.unwrap_err(),
            CoreError::NotFound(_)
        ));
    }

    #[tokio::test]
    async fn room_memory_and_session_roundtrip() {
        let store = SqliteStore::connect(":memory:").await.unwrap();
        store
            .upsert_room(Room {
                id: "jamb-art".into(),
                channel: "whatsapp".into(),
                external_id: "999@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Arts".into(),
                subject_track: Some("arts".into()),
                enabled: true,
            })
            .await
            .unwrap();

        store
            .append_room_message(NewRoomMessage {
                room_id: "jamb-art".into(),
                external_message_id: Some("msg-1".into()),
                reply_to_message_id: None,
                reply_to_excerpt: None,
                sender_name: "Ada".into(),
                role: MessageRole::Student,
                content: "First question".into(),
                created_at_epoch_ms: 100,
            })
            .await
            .unwrap();

        store
            .append_room_message(NewRoomMessage {
                room_id: "jamb-art".into(),
                external_message_id: Some("msg-2".into()),
                reply_to_message_id: Some("msg-1".into()),
                reply_to_excerpt: Some("First question".into()),
                sender_name: "Tutor".into(),
                role: MessageRole::Assistant,
                content: "First answer".into(),
                created_at_epoch_ms: 200,
            })
            .await
            .unwrap();

        let history = store.recent_room_messages("jamb-art", 10).await.unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].content, "First question");
        assert_eq!(history[1].content, "First answer");

        store
            .upsert_room_session(RoomSession {
                room_id: "jamb-art".into(),
                mode: SessionMode::Tutorial,
                active_topic_id: Some("lit-1".into()),
                state_note: "Discussing figures of speech".into(),
                updated_at_epoch_ms: 300,
            })
            .await
            .unwrap();

        let session = store.get_room_session("jamb-art").await.unwrap().unwrap();
        assert_eq!(session.mode, SessionMode::Tutorial);
        assert_eq!(session.active_topic_id.as_deref(), Some("lit-1"));
    }

    #[tokio::test]
    async fn concurrent_wal_writes_and_reads_succeed_without_locking() {
        let db_path = format!(
            "/tmp/wa-stress-{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let store = SqliteStore::connect(&db_path).await.unwrap();

        for id in ["room-a", "room-b"] {
            store
                .upsert_room(Room {
                    id: id.into(),
                    channel: "whatsapp".into(),
                    external_id: format!("{id}@g.us"),
                    kind: RoomKind::Group,
                    name: id.into(),
                    subject_track: Some("sciences".into()),
                    enabled: true,
                })
                .await
                .unwrap();
        }

        let mut handles = Vec::new();
        for i in 0..40 {
            let s = store.clone();
            let room_id = if i % 2 == 0 { "room-a" } else { "room-b" };
            handles.push(tokio::spawn(async move {
                s.append_room_message(NewRoomMessage {
                    room_id: room_id.into(),
                    external_message_id: None,
                    reply_to_message_id: None,
                    reply_to_excerpt: None,
                    sender_name: format!("Student-{i}"),
                    role: MessageRole::Student,
                    content: format!("Question {i}"),
                    created_at_epoch_ms: i as i64,
                })
                .await
                .unwrap();
                let _ = s.status().await.unwrap();
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        let a_msgs = store.recent_room_messages("room-a", 50).await.unwrap();
        let b_msgs = store.recent_room_messages("room-b", 50).await.unwrap();
        assert_eq!(a_msgs.len(), 20);
        assert_eq!(b_msgs.len(), 20);

        drop(store);
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(format!("{db_path}-wal"));
        let _ = std::fs::remove_file(format!("{db_path}-shm"));
    }
}
