use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use whatsapp_agent_core::{
    AgentConfig, ChannelAccount, ChannelConfig, ControlStatus, ControlStore, CoreError,
    InteractionMode, McpServerConfig, McpTransportKind, MessageRole, Model, ModerationMode,
    NewRoomMessage, Provider, Room, RoomKind, RoomMemoryStore, RoomMessage, RoomSession, Schedule,
    ScheduleAttempt, SessionMode, Skill, Topic, TopicSelection,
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
                sender_id TEXT,
                role TEXT NOT NULL CHECK (role IN ('student', 'assistant', 'system')),
                content TEXT NOT NULL,
                created_at_epoch_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_room_messages_room_id
                ON room_messages(room_id, id DESC);
            CREATE INDEX IF NOT EXISTS idx_room_messages_room_created
                ON room_messages(room_id, created_at_epoch_ms, id);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_room_messages_room_external_id
                ON room_messages(room_id, external_message_id)
                WHERE external_message_id IS NOT NULL;

            CREATE TABLE IF NOT EXISTS room_sessions (
                room_id TEXT PRIMARY KEY REFERENCES rooms(id) ON DELETE CASCADE,
                mode TEXT NOT NULL CHECK (mode IN ('idle', 'tutorial', 'quiz', 'paused')),
                active_topic_id TEXT,
                active_topic_selection_json TEXT,
                state_note TEXT NOT NULL DEFAULT '',
                started_at_epoch_ms INTEGER NOT NULL DEFAULT 0,
                updated_at_epoch_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS agent_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                persona_instructions TEXT NOT NULL DEFAULT '',
                reply_footer TEXT,
                max_actions_per_turn INTEGER NOT NULL DEFAULT 3
            );

            CREATE TABLE IF NOT EXISTS channel_configs (
                channel TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 1,
                auto_connect INTEGER NOT NULL DEFAULT 0,
                debounce_ms INTEGER NOT NULL DEFAULT 1500,
                moderation_mode TEXT NOT NULL DEFAULT 'delete',
                moderation_delete_stickers INTEGER NOT NULL DEFAULT 1,
                moderation_delete_links INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS mcp_servers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                transport TEXT NOT NULL CHECK (transport IN ('http', 'stdio')),
                url TEXT,
                api_key_env TEXT,
                api_key_header TEXT,
                command TEXT,
                args_json TEXT NOT NULL DEFAULT '[]',
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS schedules (
                id TEXT PRIMARY KEY,
                room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
                topic_ref TEXT NOT NULL,
                interval_minutes INTEGER NOT NULL,
                next_run_epoch_ms INTEGER NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS channel_accounts (
                id TEXT PRIMARY KEY,
                channel_type TEXT NOT NULL,
                label TEXT NOT NULL,
                session_db TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1
            );
        "#;

        sqlx::raw_sql(ddl)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        // Idempotent column upgrades for existing local dev databases.
        for stmt in [
            "ALTER TABLE room_messages ADD COLUMN external_message_id TEXT",
            "ALTER TABLE room_messages ADD COLUMN reply_to_message_id TEXT",
            "ALTER TABLE room_messages ADD COLUMN reply_to_excerpt TEXT",
            "ALTER TABLE room_messages ADD COLUMN sender_id TEXT",
            "ALTER TABLE mcp_servers ADD COLUMN api_key_header TEXT",
            "ALTER TABLE providers ADD COLUMN api_key TEXT",
            "ALTER TABLE rooms ADD COLUMN interaction_mode TEXT NOT NULL DEFAULT 'interactive'",
            "ALTER TABLE rooms ADD COLUMN model_id TEXT",
            "ALTER TABLE rooms ADD COLUMN custom_instructions TEXT",
            "ALTER TABLE schedules ADD COLUMN model_id TEXT",
            "ALTER TABLE schedules ADD COLUMN max_runs INTEGER",
            "ALTER TABLE schedules ADD COLUMN runs_completed INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE schedules ADD COLUMN last_attempt_epoch_ms INTEGER",
            "ALTER TABLE schedules ADD COLUMN last_delivery_status TEXT",
            "ALTER TABLE schedules ADD COLUMN last_delivery_detail TEXT",
            "ALTER TABLE schedules ADD COLUMN attempt_history_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE schedules ADD COLUMN topic_selection_json TEXT",
            "ALTER TABLE room_sessions ADD COLUMN active_topic_selection_json TEXT",
            "ALTER TABLE room_sessions ADD COLUMN started_at_epoch_ms INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE channel_configs ADD COLUMN moderation_delete_stickers INTEGER NOT NULL DEFAULT 1",
            "ALTER TABLE channel_configs ADD COLUMN moderation_delete_links INTEGER NOT NULL DEFAULT 1",
            "ALTER TABLE channel_configs ADD COLUMN moderation_mode TEXT NOT NULL DEFAULT 'delete'",
        ] {
            let _ = sqlx::query(stmt).execute(&self.pool).await;
        }

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_room_messages_room_created \
             ON room_messages(room_id, created_at_epoch_ms, id)",
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        self.migrate_default_channel_moderation().await?;
        self.migrate_room_message_external_id_dedupe().await?;

        // Upgrade room_sessions CHECK constraint on existing DBs to allow 'paused'.
        if let Ok(Some(sql)) = sqlx::query_scalar::<_, String>(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'room_sessions'",
        )
        .fetch_optional(&self.pool)
        .await
            && !sql.contains("'paused'")
        {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;
            sqlx::raw_sql(
                r#"
                CREATE TABLE room_sessions_new (
                    room_id TEXT PRIMARY KEY REFERENCES rooms(id) ON DELETE CASCADE,
                    mode TEXT NOT NULL CHECK (mode IN ('idle', 'tutorial', 'quiz', 'paused')),
                    active_topic_id TEXT,
                    active_topic_selection_json TEXT,
                    state_note TEXT NOT NULL DEFAULT '',
                    started_at_epoch_ms INTEGER NOT NULL DEFAULT 0,
                    updated_at_epoch_ms INTEGER NOT NULL
                );
                INSERT INTO room_sessions_new (room_id, mode, active_topic_id, active_topic_selection_json, state_note, started_at_epoch_ms, updated_at_epoch_ms)
                SELECT room_id, mode, active_topic_id, active_topic_selection_json, state_note, started_at_epoch_ms, updated_at_epoch_ms FROM room_sessions;
                DROP TABLE room_sessions;
                ALTER TABLE room_sessions_new RENAME TO room_sessions;
                "#,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
            tx.commit().await.map_err(map_sqlx_err)?;
        }

        // Migrate legacy root-level session DB paths into db/.
        sqlx::query(
            "UPDATE channel_accounts \
             SET session_db = 'db/' || session_db \
             WHERE instr(session_db, '/') = 0 \
               AND instr(session_db, '\\') = 0 \
               AND session_db <> ':memory:'",
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(())
    }

    async fn migrate_room_message_external_id_dedupe(&self) -> Result<(), CoreError> {
        // Remove duplicates before adding unique index. Keep earliest row id.
        sqlx::query(
            r#"
            DELETE FROM room_messages
            WHERE external_message_id IS NOT NULL
              AND id NOT IN (
                SELECT MIN(id)
                FROM room_messages
                WHERE external_message_id IS NOT NULL
                GROUP BY room_id, external_message_id
              )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        sqlx::query(
            r#"
            CREATE UNIQUE INDEX IF NOT EXISTS idx_room_messages_room_external_id
                ON room_messages(room_id, external_message_id)
                WHERE external_message_id IS NOT NULL
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        Ok(())
    }

    async fn migrate_default_channel_moderation(&self) -> Result<(), CoreError> {
        sqlx::query("CREATE TABLE IF NOT EXISTS applied_config_migrations (id TEXT PRIMARY KEY)")
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        const MIGRATION_ID: &str = "default-channel-moderation-delete-v1";
        let already_applied =
            sqlx::query_scalar::<_, i64>("SELECT 1 FROM applied_config_migrations WHERE id = ?")
                .bind(MIGRATION_ID)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_err)?
                .is_some();
        if already_applied {
            return Ok(());
        }

        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;
        sqlx::query(
            "UPDATE channel_configs \
             SET moderation_mode = 'delete', \
                 moderation_delete_stickers = 1, \
                 moderation_delete_links = 1",
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_err)?;
        sqlx::query("INSERT INTO applied_config_migrations (id) VALUES (?)")
            .bind(MIGRATION_ID)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
        tx.commit().await.map_err(map_sqlx_err)?;
        Ok(())
    }

    async fn delete_by_id(
        &self,
        sql: &'static str,
        label: &str,
        id: &str,
    ) -> Result<(), CoreError> {
        let res = sqlx::query(sql)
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
            "SELECT id, name, kind, base_url, api_key_env, api_key, enabled FROM providers ORDER BY id",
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
                api_key: r.get("api_key"),
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_provider(&self, provider: Provider) -> Result<Provider, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO providers (id, name, kind, base_url, api_key_env, api_key, enabled)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                kind = excluded.kind,
                base_url = excluded.base_url,
                api_key_env = excluded.api_key_env,
                api_key = COALESCE(excluded.api_key, providers.api_key),
                enabled = excluded.enabled
            "#,
        )
        .bind(&provider.id)
        .bind(&provider.name)
        .bind(&provider.kind)
        .bind(&provider.base_url)
        .bind(&provider.api_key_env)
        .bind(&provider.api_key)
        .bind(i64::from(provider.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(provider)
    }

    async fn delete_provider(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("DELETE FROM providers WHERE id = ?", "provider", id)
            .await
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
        self.delete_by_id("DELETE FROM models WHERE id = ?", "model", id)
            .await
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
        self.delete_by_id("DELETE FROM skills WHERE id = ?", "skill", id)
            .await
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
        self.delete_by_id("DELETE FROM topics WHERE id = ?", "topic", id)
            .await
    }

    async fn list_rooms(&self) -> Result<Vec<Room>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, channel, external_id, kind, name, subject_track, interaction_mode, model_id, custom_instructions, enabled FROM rooms ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.into_iter()
            .map(|r| {
                let kind_str: String = r.get("kind");
                let kind = parse_room_kind(&kind_str)?;
                let mode_str: String = r.get("interaction_mode");
                let interaction_mode = parse_interaction_mode(&mode_str);
                Ok(Room {
                    id: r.get("id"),
                    channel: r.get("channel"),
                    external_id: r.get("external_id"),
                    kind,
                    name: r.get("name"),
                    subject_track: r.get("subject_track"),
                    interaction_mode,
                    model_id: r.get("model_id"),
                    custom_instructions: r.get("custom_instructions"),
                    enabled: r.get::<i64, _>("enabled") != 0,
                })
            })
            .collect()
    }

    async fn upsert_room(&self, room: Room) -> Result<Room, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO rooms (id, channel, external_id, kind, name, subject_track, interaction_mode, model_id, custom_instructions, enabled)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                channel = excluded.channel,
                external_id = excluded.external_id,
                kind = excluded.kind,
                name = excluded.name,
                subject_track = excluded.subject_track,
                interaction_mode = excluded.interaction_mode,
                model_id = excluded.model_id,
                custom_instructions = excluded.custom_instructions,
                enabled = excluded.enabled
            "#,
        )
        .bind(&room.id)
        .bind(&room.channel)
        .bind(&room.external_id)
        .bind(room.kind.as_str())
        .bind(&room.name)
        .bind(&room.subject_track)
        .bind(room.interaction_mode.as_str())
        .bind(&room.model_id)
        .bind(&room.custom_instructions)
        .bind(i64::from(room.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(room)
    }

    async fn delete_room(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("DELETE FROM rooms WHERE id = ?", "room", id)
            .await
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

    async fn get_channel_config(&self, channel: &str) -> Result<ChannelConfig, CoreError> {
        let row = sqlx::query(
            "SELECT channel, enabled, auto_connect, debounce_ms, moderation_mode, moderation_delete_stickers, moderation_delete_links \
             FROM channel_configs WHERE channel = ?",
        )
        .bind(channel)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(match row {
            Some(r) => ChannelConfig {
                channel: r.get("channel"),
                enabled: r.get::<i64, _>("enabled") != 0,
                auto_connect: r.get::<i64, _>("auto_connect") != 0,
                debounce_ms: r.get::<i64, _>("debounce_ms").max(0) as u64,
                moderation_mode: match r.get::<String, _>("moderation_mode").as_str() {
                    "off" => ModerationMode::Off,
                    "log_only" => ModerationMode::LogOnly,
                    "delete" => ModerationMode::Delete,
                    mode => {
                        return Err(CoreError::Storage(format!(
                            "unknown moderation mode '{mode}' for channel '{channel}'"
                        )));
                    }
                },
                moderation_delete_stickers: r.get::<i64, _>("moderation_delete_stickers") != 0,
                moderation_delete_links: r.get::<i64, _>("moderation_delete_links") != 0,
            },
            None => ChannelConfig::default_for(channel),
        })
    }

    async fn set_channel_config(&self, config: ChannelConfig) -> Result<ChannelConfig, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO channel_configs (
                channel, enabled, auto_connect, debounce_ms,
                moderation_mode, moderation_delete_stickers, moderation_delete_links
            )
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(channel) DO UPDATE SET
                enabled = excluded.enabled,
                auto_connect = excluded.auto_connect,
                debounce_ms = excluded.debounce_ms,
                moderation_mode = excluded.moderation_mode,
                moderation_delete_stickers = excluded.moderation_delete_stickers,
                moderation_delete_links = excluded.moderation_delete_links
            "#,
        )
        .bind(&config.channel)
        .bind(i64::from(config.enabled))
        .bind(i64::from(config.auto_connect))
        .bind(config.debounce_ms as i64)
        .bind(config.moderation_mode.as_str())
        .bind(i64::from(config.moderation_delete_stickers))
        .bind(i64::from(config.moderation_delete_links))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(config)
    }

    async fn list_mcp_servers(&self) -> Result<Vec<McpServerConfig>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, name, transport, url, api_key_env, api_key_header, command, args_json, enabled FROM mcp_servers ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.into_iter()
            .map(|r| {
                let transport_str: String = r.get("transport");
                let transport = match transport_str.as_str() {
                    "http" => McpTransportKind::Http,
                    "stdio" => McpTransportKind::Stdio,
                    other => {
                        return Err(CoreError::Storage(format!(
                            "unknown mcp transport '{other}'"
                        )));
                    }
                };
                let args_json: String = r.get("args_json");
                let args: Vec<String> = serde_json::from_str(&args_json)
                    .map_err(|e| CoreError::Storage(format!("invalid mcp args_json: {e}")))?;

                Ok(McpServerConfig {
                    id: r.get("id"),
                    name: r.get("name"),
                    transport,
                    url: r.get("url"),
                    api_key_env: r.get("api_key_env"),
                    api_key_header: r.get("api_key_header"),
                    command: r.get("command"),
                    args,
                    enabled: r.get::<i64, _>("enabled") != 0,
                })
            })
            .collect()
    }

    async fn upsert_mcp_server(
        &self,
        server: McpServerConfig,
    ) -> Result<McpServerConfig, CoreError> {
        let args_json =
            serde_json::to_string(&server.args).map_err(|e| CoreError::Storage(e.to_string()))?;

        sqlx::query(
            r#"
            INSERT INTO mcp_servers (id, name, transport, url, api_key_env, api_key_header, command, args_json, enabled)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                transport = excluded.transport,
                url = excluded.url,
                api_key_env = excluded.api_key_env,
                api_key_header = excluded.api_key_header,
                command = excluded.command,
                args_json = excluded.args_json,
                enabled = excluded.enabled
            "#,
        )
        .bind(&server.id)
        .bind(&server.name)
        .bind(server.transport.as_str())
        .bind(&server.url)
        .bind(&server.api_key_env)
        .bind(&server.api_key_header)
        .bind(&server.command)
        .bind(&args_json)
        .bind(i64::from(server.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(server)
    }

    async fn delete_mcp_server(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("DELETE FROM mcp_servers WHERE id = ?", "mcp server", id)
            .await
    }

    async fn list_schedules(&self) -> Result<Vec<Schedule>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, room_id, topic_ref, interval_minutes, next_run_epoch_ms, model_id, max_runs, runs_completed, last_attempt_epoch_ms, last_delivery_status, last_delivery_detail, attempt_history_json, topic_selection_json, enabled FROM schedules ORDER BY next_run_epoch_ms",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        let schedules = rows
            .into_iter()
            .map(|r| {
                let history_json: String = r.get("attempt_history_json");
                let attempt_history = serde_json::from_str::<Vec<ScheduleAttempt>>(&history_json)
                    .map_err(|error| {
                    CoreError::Storage(format!("invalid schedule attempt history: {error}"))
                })?;
                let selection_json: Option<String> = r.get("topic_selection_json");
                let topic_selection = selection_json
                    .map(|json| serde_json::from_str::<TopicSelection>(&json))
                    .transpose()
                    .map_err(|error| {
                        CoreError::Storage(format!("invalid schedule topic selection: {error}"))
                    })?;
                Ok(Schedule {
                    id: r.get("id"),
                    room_id: r.get("room_id"),
                    topic_ref: r.get("topic_ref"),
                    interval_minutes: r.get::<i64, _>("interval_minutes").max(1) as u64,
                    next_run_epoch_ms: r.get("next_run_epoch_ms"),
                    model_id: r.get("model_id"),
                    max_runs: r.get::<Option<i64>, _>("max_runs").map(|v| v.max(1) as u64),
                    runs_completed: r.get::<i64, _>("runs_completed").max(0) as u64,
                    last_attempt_epoch_ms: r.get("last_attempt_epoch_ms"),
                    last_delivery_status: r.get("last_delivery_status"),
                    last_delivery_detail: r.get("last_delivery_detail"),
                    attempt_history,
                    topic_selection,
                    enabled: r.get::<i64, _>("enabled") != 0,
                })
            })
            .collect::<Result<Vec<_>, CoreError>>()?;
        Ok(schedules)
    }

    async fn upsert_schedule(&self, schedule: Schedule) -> Result<Schedule, CoreError> {
        let attempt_history_json =
            serde_json::to_string(&schedule.attempt_history).map_err(|error| {
                CoreError::Storage(format!("failed to encode schedule history: {error}"))
            })?;
        let topic_selection_json = schedule
            .topic_selection
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| {
                CoreError::Storage(format!(
                    "failed to encode schedule topic selection: {error}"
                ))
            })?;
        sqlx::query(
            r#"
            INSERT INTO schedules (id, room_id, topic_ref, interval_minutes, next_run_epoch_ms, model_id, max_runs, runs_completed, last_attempt_epoch_ms, last_delivery_status, last_delivery_detail, attempt_history_json, topic_selection_json, enabled)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                room_id = excluded.room_id,
                topic_ref = excluded.topic_ref,
                interval_minutes = excluded.interval_minutes,
                next_run_epoch_ms = excluded.next_run_epoch_ms,
                model_id = excluded.model_id,
                max_runs = excluded.max_runs,
                runs_completed = excluded.runs_completed,
                last_attempt_epoch_ms = excluded.last_attempt_epoch_ms,
                last_delivery_status = excluded.last_delivery_status,
                last_delivery_detail = excluded.last_delivery_detail,
                attempt_history_json = excluded.attempt_history_json,
                topic_selection_json = excluded.topic_selection_json,
                enabled = excluded.enabled
            "#,
        )
        .bind(&schedule.id)
        .bind(&schedule.room_id)
        .bind(&schedule.topic_ref)
        .bind(schedule.interval_minutes as i64)
        .bind(schedule.next_run_epoch_ms)
        .bind(&schedule.model_id)
        .bind(schedule.max_runs.map(|v| v as i64))
        .bind(schedule.runs_completed as i64)
        .bind(schedule.last_attempt_epoch_ms)
        .bind(&schedule.last_delivery_status)
        .bind(&schedule.last_delivery_detail)
        .bind(attempt_history_json)
        .bind(topic_selection_json)
        .bind(i64::from(schedule.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(schedule)
    }

    async fn delete_schedule(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id("DELETE FROM schedules WHERE id = ?", "schedule", id)
            .await
    }

    async fn list_channel_accounts(&self) -> Result<Vec<ChannelAccount>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, channel_type, label, session_db, enabled FROM channel_accounts ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(rows
            .into_iter()
            .map(|r| ChannelAccount {
                id: r.get("id"),
                channel_type: r.get("channel_type"),
                label: r.get("label"),
                session_db: r.get("session_db"),
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    async fn upsert_channel_account(
        &self,
        account: ChannelAccount,
    ) -> Result<ChannelAccount, CoreError> {
        sqlx::query(
            r#"
            INSERT INTO channel_accounts (id, channel_type, label, session_db, enabled)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                channel_type = excluded.channel_type,
                label = excluded.label,
                session_db = excluded.session_db,
                enabled = excluded.enabled
            "#,
        )
        .bind(&account.id)
        .bind(&account.channel_type)
        .bind(&account.label)
        .bind(&account.session_db)
        .bind(i64::from(account.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(account)
    }

    async fn delete_channel_account(&self, id: &str) -> Result<(), CoreError> {
        self.delete_by_id(
            "DELETE FROM channel_accounts WHERE id = ?",
            "channel account",
            id,
        )
        .await
    }
}

#[async_trait]
impl RoomMemoryStore for SqliteStore {
    async fn append_room_message(&self, msg: NewRoomMessage) -> Result<RoomMessage, CoreError> {
        let res = sqlx::query(
            r#"
            INSERT INTO room_messages (
                room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                sender_name, sender_id, role, content, created_at_epoch_ms
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(room_id, external_message_id) WHERE external_message_id IS NOT NULL DO NOTHING
            "#,
        )
        .bind(&msg.room_id)
        .bind(&msg.external_message_id)
        .bind(&msg.reply_to_message_id)
        .bind(&msg.reply_to_excerpt)
        .bind(&msg.sender_name)
        .bind(&msg.sender_id)
        .bind(msg.role.as_str())
        .bind(&msg.content)
        .bind(msg.created_at_epoch_ms)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        if res.rows_affected() == 0
            && let Some(external_message_id) = msg.external_message_id.as_deref()
            && let Some(existing) = sqlx::query(
                r#"
                    SELECT id, room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                           sender_name, sender_id, role, content, created_at_epoch_ms
                    FROM room_messages
                    WHERE room_id = ? AND external_message_id = ?
                    LIMIT 1
                    "#,
            )
            .bind(&msg.room_id)
            .bind(external_message_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_err)?
        {
            let role_str: String = existing.get("role");
            return Ok(RoomMessage {
                id: existing.get("id"),
                room_id: existing.get("room_id"),
                external_message_id: existing.get("external_message_id"),
                reply_to_message_id: existing.get("reply_to_message_id"),
                reply_to_excerpt: existing.get("reply_to_excerpt"),
                sender_name: existing.get("sender_name"),
                sender_id: existing.get("sender_id"),
                role: parse_message_role(&role_str)?,
                content: existing.get("content"),
                created_at_epoch_ms: existing.get("created_at_epoch_ms"),
            });
        }
        // Fallback: should be rare; return the message as-is with id 0.

        Ok(RoomMessage {
            id: res.last_insert_rowid(),
            room_id: msg.room_id,
            external_message_id: msg.external_message_id,
            reply_to_message_id: msg.reply_to_message_id,
            reply_to_excerpt: msg.reply_to_excerpt,
            sender_name: msg.sender_name,
            sender_id: msg.sender_id,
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
                sender_name, sender_id, role, content, created_at_epoch_ms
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
                    sender_id: r.get("sender_id"),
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

    async fn room_messages_page(
        &self,
        room_id: &str,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<RoomMessage>, CoreError> {
        let rows = if let Some(before_id) = before_id {
            sqlx::query(
                r#"
                SELECT
                    id, room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                    sender_name, sender_id, role, content, created_at_epoch_ms
                FROM room_messages
                WHERE room_id = ? AND id < ?
                ORDER BY id DESC
                LIMIT ?
                "#,
            )
            .bind(room_id)
            .bind(before_id)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_err)?
        } else {
            sqlx::query(
                r#"
                SELECT
                    id, room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                    sender_name, sender_id, role, content, created_at_epoch_ms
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
            .map_err(map_sqlx_err)?
        };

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
                    sender_id: r.get("sender_id"),
                    role: parse_message_role(&role_str)?,
                    content: r.get("content"),
                    created_at_epoch_ms: r.get("created_at_epoch_ms"),
                })
            })
            .collect::<Result<Vec<_>, CoreError>>()?;

        messages.reverse();
        Ok(messages)
    }

    async fn room_messages_since(
        &self,
        room_id: &str,
        created_after_epoch_ms: i64,
    ) -> Result<Vec<RoomMessage>, CoreError> {
        let rows = sqlx::query(
            r#"
            SELECT
                id, room_id, external_message_id, reply_to_message_id, reply_to_excerpt,
                sender_name, sender_id, role, content, created_at_epoch_ms
            FROM room_messages
            WHERE room_id = ? AND created_at_epoch_ms >= ?
            ORDER BY id ASC
            "#,
        )
        .bind(room_id)
        .bind(created_after_epoch_ms)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.into_iter()
            .map(|r| {
                let role_str: String = r.get("role");
                Ok(RoomMessage {
                    id: r.get("id"),
                    room_id: r.get("room_id"),
                    external_message_id: r.get("external_message_id"),
                    reply_to_message_id: r.get("reply_to_message_id"),
                    reply_to_excerpt: r.get("reply_to_excerpt"),
                    sender_name: r.get("sender_name"),
                    sender_id: r.get("sender_id"),
                    role: parse_message_role(&role_str)?,
                    content: r.get("content"),
                    created_at_epoch_ms: r.get("created_at_epoch_ms"),
                })
            })
            .collect()
    }

    async fn get_room_session(&self, room_id: &str) -> Result<Option<RoomSession>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT room_id, mode, active_topic_id, active_topic_selection_json, state_note, started_at_epoch_ms, updated_at_epoch_ms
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
                topic_selection: r
                    .get::<Option<String>, _>("active_topic_selection_json")
                    .map(|json| {
                        serde_json::from_str::<TopicSelection>(&json).map_err(|error| {
                            CoreError::Storage(format!(
                                "invalid active topic selection JSON: {error}"
                            ))
                        })
                    })
                    .transpose()?,
                state_note: r.get("state_note"),
                started_at_epoch_ms: r.get("started_at_epoch_ms"),
                updated_at_epoch_ms: r.get("updated_at_epoch_ms"),
            })
        })
        .transpose()
    }

    async fn upsert_room_session(&self, session: RoomSession) -> Result<RoomSession, CoreError> {
        let selection_json = session
            .topic_selection
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| {
                CoreError::Storage(format!("could not serialize active topic selection: {error}"))
            })?;
        sqlx::query(
            r#"
            INSERT INTO room_sessions (room_id, mode, active_topic_id, active_topic_selection_json, state_note, started_at_epoch_ms, updated_at_epoch_ms)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(room_id) DO UPDATE SET
                mode = excluded.mode,
                active_topic_id = excluded.active_topic_id,
                active_topic_selection_json = excluded.active_topic_selection_json,
                state_note = excluded.state_note,
                started_at_epoch_ms = excluded.started_at_epoch_ms,
                updated_at_epoch_ms = excluded.updated_at_epoch_ms
            "#,
        )
        .bind(&session.room_id)
        .bind(session.mode.as_str())
        .bind(&session.active_topic_id)
        .bind(selection_json)
        .bind(&session.state_note)
        .bind(session.started_at_epoch_ms)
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
        other => Err(CoreError::Storage(format!(
            "unknown message role '{other}'"
        ))),
    }
}

fn parse_session_mode(raw: &str) -> Result<SessionMode, CoreError> {
    match raw {
        "idle" => Ok(SessionMode::Idle),
        "tutorial" => Ok(SessionMode::Tutorial),
        "quiz" => Ok(SessionMode::Quiz),
        "paused" => Ok(SessionMode::Paused),
        other => Err(CoreError::Storage(format!(
            "unknown session mode '{other}'"
        ))),
    }
}

fn parse_room_kind(raw: &str) -> Result<RoomKind, CoreError> {
    match raw {
        "group" => Ok(RoomKind::Group),
        "channel" => Ok(RoomKind::Channel),
        other => Err(CoreError::Storage(format!("unknown room kind '{other}'"))),
    }
}

fn parse_interaction_mode(raw: &str) -> InteractionMode {
    match raw {
        "broadcast_only" => InteractionMode::BroadcastOnly,
        "mentions_only" => InteractionMode::MentionsOnly,
        _ => InteractionMode::Interactive,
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
                api_key: None,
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
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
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
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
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
                sender_id: Some("ada-jid".into()),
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
                sender_id: None,
                role: MessageRole::Assistant,
                content: "First answer".into(),
                created_at_epoch_ms: 200,
            })
            .await
            .unwrap();

        store
            .append_room_message(NewRoomMessage {
                room_id: "jamb-art".into(),
                external_message_id: Some("msg-3".into()),
                reply_to_message_id: None,
                reply_to_excerpt: None,
                sender_name: "Ada".into(),
                sender_id: Some("ada-jid".into()),
                role: MessageRole::Student,
                content: "Follow-up question".into(),
                created_at_epoch_ms: 400,
            })
            .await
            .unwrap();

        let history = store.recent_room_messages("jamb-art", 10).await.unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].content, "First question");
        assert_eq!(history[0].sender_id.as_deref(), Some("ada-jid"));
        assert_eq!(history[1].content, "First answer");
        let session_history = store.room_messages_since("jamb-art", 200).await.unwrap();
        assert_eq!(
            session_history.iter().map(|msg| msg.id).collect::<Vec<_>>(),
            vec![history[1].id, history[2].id]
        );

        store
            .upsert_room_session(RoomSession {
                room_id: "jamb-art".into(),
                mode: SessionMode::Tutorial,
                active_topic_id: Some("lit-1".into()),
                topic_selection: Some(TopicSelection::Saved {
                    topic_id: "lit-1".into(),
                }),
                state_note: "Discussing figures of speech".into(),
                started_at_epoch_ms: 200,
                updated_at_epoch_ms: 300,
            })
            .await
            .unwrap();

        let session = store.get_room_session("jamb-art").await.unwrap().unwrap();
        assert_eq!(session.mode, SessionMode::Tutorial);
        assert_eq!(session.started_at_epoch_ms, 200);
        assert_eq!(session.active_topic_id.as_deref(), Some("lit-1"));
        assert_eq!(
            session.topic_selection,
            Some(TopicSelection::Saved {
                topic_id: "lit-1".into()
            })
        );
    }

    #[tokio::test]
    async fn room_message_dedupe_and_pagination() {
        let store = SqliteStore::connect(":memory:").await.unwrap();
        store
            .upsert_room(Room {
                id: "room-hist".into(),
                channel: "whatsapp".into(),
                external_id: "hist@g.us".into(),
                kind: RoomKind::Group,
                name: "History".into(),
                subject_track: None,
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        let first = store
            .append_room_message(NewRoomMessage {
                room_id: "room-hist".into(),
                external_message_id: Some("wa-1".into()),
                reply_to_message_id: None,
                reply_to_excerpt: None,
                sender_name: "A".into(),
                sender_id: None,
                role: MessageRole::Student,
                content: "one".into(),
                created_at_epoch_ms: 1,
            })
            .await
            .unwrap();
        let dup = store
            .append_room_message(NewRoomMessage {
                room_id: "room-hist".into(),
                external_message_id: Some("wa-1".into()),
                reply_to_message_id: None,
                reply_to_excerpt: None,
                sender_name: "A".into(),
                sender_id: None,
                role: MessageRole::Student,
                content: "one".into(),
                created_at_epoch_ms: 1,
            })
            .await
            .unwrap();
        assert_eq!(first.id, dup.id);

        store
            .append_room_message(NewRoomMessage {
                room_id: "room-hist".into(),
                external_message_id: Some("wa-2".into()),
                reply_to_message_id: None,
                reply_to_excerpt: None,
                sender_name: "B".into(),
                sender_id: None,
                role: MessageRole::Student,
                content: "two".into(),
                created_at_epoch_ms: 2,
            })
            .await
            .unwrap();

        let all = store.recent_room_messages("room-hist", 10).await.unwrap();
        assert_eq!(all.len(), 2);
        let page = store
            .room_messages_page("room-hist", Some(all[1].id), 10)
            .await
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].external_message_id.as_deref(), Some("wa-1"));
    }

    #[tokio::test]
    async fn channel_moderation_defaults_to_delete_and_preserves_explicit_opt_out() {
        let store = SqliteStore::connect(":memory:").await.unwrap();
        let defaults = store.get_channel_config("whatsapp").await.unwrap();
        assert_eq!(defaults.moderation_mode, ModerationMode::Delete);
        assert!(defaults.moderation_delete_stickers);
        assert!(defaults.moderation_delete_links);

        let configured = ChannelConfig {
            channel: "whatsapp".into(),
            enabled: true,
            auto_connect: false,
            debounce_ms: 1500,
            moderation_mode: ModerationMode::Off,
            moderation_delete_stickers: false,
            moderation_delete_links: false,
        };
        store.set_channel_config(configured.clone()).await.unwrap();
        sqlx::query("DELETE FROM applied_config_migrations WHERE id = ?")
            .bind("default-channel-moderation-delete-v1")
            .execute(&store.pool)
            .await
            .unwrap();
        store.migrate_default_channel_moderation().await.unwrap();
        let migrated = store.get_channel_config("whatsapp").await.unwrap();
        assert_eq!(migrated.moderation_mode, ModerationMode::Delete);
        assert!(migrated.moderation_delete_stickers);
        assert!(migrated.moderation_delete_links);

        store.set_channel_config(configured.clone()).await.unwrap();
        store.migrate_default_channel_moderation().await.unwrap();
        assert_eq!(
            store.get_channel_config("whatsapp").await.unwrap(),
            configured
        );
    }

    #[tokio::test]
    async fn schedule_topic_selection_roundtrips_with_legacy_rows() {
        let store = SqliteStore::connect(":memory:").await.unwrap();
        store
            .upsert_room(Room {
                id: "schedule-room".into(),
                channel: "whatsapp".into(),
                external_id: "321@g.us".into(),
                kind: RoomKind::Group,
                name: "Schedule room".into(),
                subject_track: None,
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        let schedule = Schedule {
            id: "catalog-topic".into(),
            room_id: "schedule-room".into(),
            topic_ref: "JAMB Physics: Motion".into(),
            interval_minutes: 1440,
            next_run_epoch_ms: 10_000,
            model_id: None,
            max_runs: None,
            runs_completed: 0,
            last_attempt_epoch_ms: None,
            last_delivery_status: None,
            last_delivery_detail: None,
            attempt_history: vec![],
            topic_selection: Some(TopicSelection::Catalog {
                exam_code: "JAMB".into(),
                subject_slug: "physics".into(),
                topic_slug: "motion".into(),
                subtopic_slug: None,
            }),
            enabled: true,
        };
        store.upsert_schedule(schedule.clone()).await.unwrap();
        assert_eq!(store.list_schedules().await.unwrap(), vec![schedule]);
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
                    interaction_mode: InteractionMode::Interactive,
                    model_id: None,
                    custom_instructions: None,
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
                    sender_id: Some(format!("jid-{i}")),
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
