//! SQLite adapter. The domain never sees SQL or rusqlite types.

use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use wa_domain::error::PortResult;
use wa_domain::model::{
    ApprovalRequest, ApprovalStatus, AuditEvent, ChatId, ConversationTurn, Inbound, MessageId,
    SessionEvent, SkillId, Speaker, Timestamp, Topic, TopicStatus, TutorSession,
};
use wa_domain::observation::{
    CorrelationKey, SourceSurface, TraceMode, TraceOutcome, TraceRecord, TraceRef, TutorObservation,
};
use wa_domain::ports::{ObservationStore, StateRepository};

const MIGRATION_0001: &str = include_str!("../migrations/0001_init.sql");
const MIGRATION_0002: &str = include_str!("../migrations/0002_conversation_turns.sql");
const MIGRATION_0003: &str = include_str!("../migrations/0003_lesson_state.sql");
const MIGRATION_0004: &str = include_str!("../migrations/0004_tutor_sessions.sql");
const MIGRATION_0005: &str = include_str!("../migrations/0005_typed_observations.sql");

#[derive(Debug)]
pub struct SqliteState {
    conn: Mutex<Connection>,
}

impl SqliteState {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| rusqlite::Error::InvalidPath(err.to_string().into()))?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let state = Self {
            conn: Mutex::new(conn),
        };
        state.migrate()?;
        Ok(state)
    }

    pub fn in_memory() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        let state = Self {
            conn: Mutex::new(conn),
        };
        state.migrate()?;
        Ok(state)
    }

    fn migrate(&self) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock().expect("state mutex");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at INTEGER NOT NULL
            );",
        )?;
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 1",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0001)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (1, 0)",
                [],
            )?;
            tx.commit()?;
        }
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 2",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0002)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (2, 0)",
                [],
            )?;
            tx.commit()?;
        }
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 3",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0003)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (3, 0)",
                [],
            )?;
            tx.commit()?;
        }
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 4",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0004)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (4, 0)",
                [],
            )?;
            tx.commit()?;
        }
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 5",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0005)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (5, 0)",
                [],
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Read-modify-write under the connection lock, so a fingerprint check and
    /// the resulting transition cannot be interleaved with another approval.
    fn transition_approval(
        &self,
        id: &str,
        fingerprint: &str,
        target: ApprovalStatus,
    ) -> PortResult<Option<ApprovalRequest>> {
        let conn = self.conn.lock().expect("state mutex");
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM approvals WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let mut approval: ApprovalRequest = serde_json::from_str(&raw)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        if approval.status != ApprovalStatus::Pending || approval.fingerprint != fingerprint {
            return Ok(None);
        }
        approval.status = target;
        let payload = serde_json::to_string(&approval)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        conn.execute(
            "UPDATE approvals SET payload = ?1 WHERE id = ?2",
            params![payload, id],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(Some(approval))
    }
}

#[async_trait]
impl StateRepository for SqliteState {
    async fn ping(&self) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.query_row("SELECT 1", [], |_| Ok(()))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn is_duplicate(&self, id: &MessageId) -> PortResult<bool> {
        let conn = self.conn.lock().expect("state mutex");
        let found = conn
            .query_row(
                "SELECT 1 FROM seen_messages WHERE id = ?1",
                params![id.as_str()],
                |_| Ok(()),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(found.is_some())
    }

    async fn mark_seen(&self, inbound: &Inbound) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT OR IGNORE INTO seen_messages (id, received_at) VALUES (?1, ?2)",
            params![inbound.id.as_str(), inbound.received_at.as_secs()],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn append_turn(&self, chat: &ChatId, turn: &ConversationTurn) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        let speaker = match turn.speaker {
            Speaker::Student => "Student",
            Speaker::Tutor => "Tutor",
            _ => return Err(wa_domain::PortError::Invalid("unknown speaker".to_owned())),
        };
        conn.execute(
            "INSERT INTO turns (chat, speaker, text, at) VALUES (?1, ?2, ?3, ?4)",
            params![chat.as_str(), speaker, turn.text, turn.at.as_secs()],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn recent_turns(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<ConversationTurn>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare(
                "SELECT speaker, text, at FROM turns WHERE chat = ?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map(
                params![chat.as_str(), i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut turns = Vec::new();
        for row in rows {
            let (speaker, text, at) =
                row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            let speaker = match speaker.as_str() {
                "Student" => Speaker::Student,
                "Tutor" => Speaker::Tutor,
                other => {
                    return Err(wa_domain::PortError::Backend(format!(
                        "unknown stored speaker: {other}"
                    )));
                }
            };
            turns.push(ConversationTurn {
                speaker,
                text,
                at: Timestamp::from_secs(at),
            });
        }
        turns.reverse();
        Ok(turns)
    }

    async fn load_session(&self, chat: &ChatId) -> PortResult<Option<TutorSession>> {
        let conn = self.conn.lock().expect("state mutex");
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM tutor_sessions WHERE chat = ?1",
                params![chat.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        raw.map(|payload| {
            serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(format!("tutor_session: {err}")))
        })
        .transpose()
    }

    async fn save_session(&self, session: &TutorSession) -> PortResult<()> {
        let payload = serde_json::to_string(session)
            .map_err(|err| wa_domain::PortError::Backend(format!("tutor_session: {err}")))?;
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT INTO tutor_sessions (chat, payload, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(chat) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
            params![session.chat.as_str(), payload, session.updated_at.as_secs()],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn append_session_events(
        &self,
        chat: &ChatId,
        events: &[SessionEvent],
    ) -> PortResult<()> {
        if events.is_empty() {
            return Ok(());
        }
        // Sequence assignment and all inserts happen inside one transaction
        // under the connection lock. Caller IDs, chats and sequences are
        // deliberately discarded in favour of canonical values.
        let conn = self.conn.lock().expect("state mutex");
        let tx = conn
            .unchecked_transaction()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM session_events WHERE chat = ?1",
                params![chat.as_str()],
                |row| row.get(0),
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO session_events (id, chat, seq, at, payload)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            for event in events {
                let next = seq.checked_add(1).ok_or_else(|| {
                    wa_domain::PortError::Invalid("session event sequence overflow".to_owned())
                })?;
                let id = format!("session-event-{}:{next}", chat.as_str());
                let canonical = SessionEvent {
                    id: id.clone(),
                    chat: chat.clone(),
                    seq: u64::try_from(next).map_err(|_| {
                        wa_domain::PortError::Invalid("session event sequence overflow".to_owned())
                    })?,
                    at: event.at,
                    kind: event.kind,
                    text: event.text.clone(),
                };
                let payload = serde_json::to_string(&canonical).map_err(|err| {
                    wa_domain::PortError::Backend(format!("session_event: {err}"))
                })?;
                stmt.execute(params![
                    id,
                    chat.as_str(),
                    next,
                    event.at.as_secs(),
                    payload
                ])
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
                seq = next;
            }
        }
        tx.commit()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn session_events(&self, chat: &ChatId, limit: usize) -> PortResult<Vec<SessionEvent>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM session_events WHERE chat = ?1 ORDER BY seq ASC LIMIT ?2")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map(
                params![chat.as_str(), i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut events = Vec::new();
        for row in rows {
            let raw = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            events.push(
                serde_json::from_str::<SessionEvent>(&raw).map_err(|err| {
                    wa_domain::PortError::Backend(format!("session_event: {err}"))
                })?,
            );
        }
        Ok(events)
    }

    async fn trim_session_events(&self, chat: &ChatId, keep: usize) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "DELETE FROM session_events WHERE chat = ?1 AND seq NOT IN (
                SELECT seq FROM session_events WHERE chat = ?1 ORDER BY seq DESC LIMIT ?2
             )",
            params![chat.as_str(), i64::try_from(keep).unwrap_or(i64::MAX)],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn load_topics(&self, chat: &ChatId) -> PortResult<Vec<Topic>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM topics WHERE chat = ?1")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map(params![chat.as_str()], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut topics = Vec::new();
        for row in rows {
            let payload = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            let topic: Topic = serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            topics.push(topic);
        }
        Ok(topics)
    }

    async fn list_topics(&self, limit: usize) -> PortResult<Vec<Topic>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM topics")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut topics = Vec::new();
        for row in rows {
            let raw = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            topics.push(
                serde_json::from_str::<Topic>(&raw)
                    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?,
            );
        }
        topics.sort_by(|left, right| {
            left.next_due
                .cmp(&right.next_due)
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        });
        topics.truncate(limit);
        Ok(topics)
    }

    async fn save_topic(&self, topic: &Topic) -> PortResult<()> {
        let payload = serde_json::to_string(topic)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT OR REPLACE INTO topics (id, chat, payload) VALUES (?1, ?2, ?3)",
            params![topic.id.as_str(), topic.chat.as_str(), payload],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn list_due_topics(&self, now: Timestamp, limit: usize) -> PortResult<Vec<Topic>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM topics")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut due = Vec::new();
        for row in rows {
            let raw = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            let topic: Topic = serde_json::from_str(&raw)
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            if topic.status == TopicStatus::Pending && topic.next_due <= now {
                due.push(topic);
            }
        }
        due.sort_by(|left, right| {
            left.next_due
                .cmp(&right.next_due)
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        });
        due.truncate(limit);
        Ok(due)
    }

    async fn advance_topic(
        &self,
        id: &SkillId,
        next_due: Timestamp,
        status: TopicStatus,
    ) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM topics WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let Some(raw) = raw else {
            return Ok(());
        };
        let mut topic: Topic = serde_json::from_str(&raw)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        topic.next_due = next_due;
        topic.status = status;
        let payload = serde_json::to_string(&topic)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        conn.execute(
            "UPDATE topics SET payload = ?1 WHERE id = ?2",
            params![payload, id.as_str()],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn append_audit(&self, event: &AuditEvent) -> PortResult<()> {
        let payload = serde_json::to_string(event)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT OR REPLACE INTO audit (id, at, payload) VALUES (?1, ?2, ?3)",
            params![event.id, event.at.as_secs(), payload],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn list_audit(&self, limit: usize) -> PortResult<Vec<AuditEvent>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM audit ORDER BY rowid DESC LIMIT ?1")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map(params![limit], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut events = Vec::new();
        for row in rows {
            let raw = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            events.push(
                serde_json::from_str(&raw)
                    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?,
            );
        }
        Ok(events)
    }

    async fn save_approval(&self, approval: &ApprovalRequest) -> PortResult<()> {
        let payload = serde_json::to_string(approval)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT OR REPLACE INTO approvals (id, payload) VALUES (?1, ?2)",
            params![approval.id, payload],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn load_approval(&self, id: &str) -> PortResult<Option<ApprovalRequest>> {
        let conn = self.conn.lock().expect("state mutex");
        let payload: Option<String> = conn
            .query_row(
                "SELECT payload FROM approvals WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        match payload {
            None => Ok(None),
            Some(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|err| wa_domain::PortError::Backend(err.to_string())),
        }
    }

    async fn list_approvals(&self) -> PortResult<Vec<ApprovalRequest>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM approvals ORDER BY id")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut approvals = Vec::new();
        for row in rows {
            let raw = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            approvals.push(
                serde_json::from_str(&raw)
                    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?,
            );
        }
        Ok(approvals)
    }

    async fn consume_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>> {
        self.transition_approval(id, fingerprint, ApprovalStatus::Approved)
    }

    async fn deny_approval(
        &self,
        id: &str,
        fingerprint: &str,
    ) -> PortResult<Option<ApprovalRequest>> {
        self.transition_approval(id, fingerprint, ApprovalStatus::Denied)
    }
}

fn surface_name(surface: SourceSurface) -> &'static str {
    match surface {
        SourceSurface::WhatsAppInbound => "whatsapp_inbound",
        SourceSurface::PresenceChannel => "presence_channel",
        SourceSurface::OutboundStatus => "outbound_status",
        SourceSurface::Scheduler => "scheduler",
        SourceSurface::AdminApi => "admin_api",
        SourceSurface::ControlParser => "control_parser",
        _ => "unknown",
    }
}

fn parse_surface(raw: &str) -> PortResult<SourceSurface> {
    match raw {
        "whatsapp_inbound" => Ok(SourceSurface::WhatsAppInbound),
        "presence_channel" => Ok(SourceSurface::PresenceChannel),
        "outbound_status" => Ok(SourceSurface::OutboundStatus),
        "scheduler" => Ok(SourceSurface::Scheduler),
        "admin_api" => Ok(SourceSurface::AdminApi),
        "control_parser" => Ok(SourceSurface::ControlParser),
        other => Err(wa_domain::PortError::Backend(format!(
            "unknown stored source surface: {other}"
        ))),
    }
}

fn mode_name(mode: TraceMode) -> &'static str {
    match mode {
        TraceMode::Shadow => "shadow",
        TraceMode::Live => "live",
        _ => "unknown",
    }
}

fn parse_mode(raw: &str) -> PortResult<TraceMode> {
    match raw {
        "shadow" => Ok(TraceMode::Shadow),
        "live" => Ok(TraceMode::Live),
        other => Err(wa_domain::PortError::Backend(format!(
            "unknown stored trace mode: {other}"
        ))),
    }
}

fn outcome_name(outcome: TraceOutcome) -> &'static str {
    match outcome {
        TraceOutcome::Sent => "sent",
        TraceOutcome::Silent => "silent",
        TraceOutcome::Denied => "denied",
        TraceOutcome::Failed => "failed",
        TraceOutcome::PendingApproval => "pending_approval",
        TraceOutcome::Superseded => "superseded",
        _ => "unknown",
    }
}

fn parse_outcome(raw: &str) -> PortResult<TraceOutcome> {
    match raw {
        "sent" => Ok(TraceOutcome::Sent),
        "silent" => Ok(TraceOutcome::Silent),
        "denied" => Ok(TraceOutcome::Denied),
        "failed" => Ok(TraceOutcome::Failed),
        "pending_approval" => Ok(TraceOutcome::PendingApproval),
        "superseded" => Ok(TraceOutcome::Superseded),
        other => Err(wa_domain::PortError::Backend(format!(
            "unknown stored trace outcome: {other}"
        ))),
    }
}

fn correlation_kind(trace: &TraceRecord) -> &'static str {
    match &trace.correlation_key {
        CorrelationKey::InboundSequence { .. } => "inbound_sequence",
        CorrelationKey::Synthetic { .. } => "synthetic",
        _ => "unknown",
    }
}

fn stored_trace_ref(raw: &str) -> PortResult<TraceRef> {
    let encoded =
        serde_json::to_string(raw).map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    serde_json::from_str(&encoded)
        .map_err(|err| wa_domain::PortError::Backend(format!("stored trace ref: {err}")))
}

fn trace_from_columns(
    trace_ref: String,
    correlation_key: String,
    source_surface: String,
    mode: String,
    outcome: String,
    created_at: i64,
) -> PortResult<TraceRecord> {
    Ok(TraceRecord {
        trace_ref: stored_trace_ref(&trace_ref)?,
        correlation_key: serde_json::from_str(&correlation_key)
            .map_err(|err| wa_domain::PortError::Backend(format!("stored correlation: {err}")))?,
        source_surface: parse_surface(&source_surface)?,
        mode: parse_mode(&mode)?,
        outcome: parse_outcome(&outcome)?,
        created_at: Timestamp::from_secs(created_at),
    })
}

#[async_trait]
impl ObservationStore for SqliteState {
    async fn append_observation(&self, observation: &TutorObservation) -> PortResult<()> {
        let payload = serde_json::to_string(observation)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let surface = surface_name(observation.source_surface);
        let conn = self.conn.lock().expect("state mutex");
        let existing: Option<String> = conn
            .query_row(
                "SELECT payload FROM typed_observations
                 WHERE trace_ref = ?1 AND sequence = ?2 AND source_surface = ?3",
                params![
                    observation.trace_ref.as_str(),
                    observation.sequence,
                    surface
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        if let Some(existing) = existing {
            return if existing == payload {
                Ok(())
            } else {
                Err(wa_domain::PortError::Invalid(
                    "conflicting observation append".to_owned(),
                ))
            };
        }
        conn.execute(
            "INSERT INTO typed_observations (trace_ref, sequence, source_surface, payload)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                observation.trace_ref.as_str(),
                observation.sequence,
                surface,
                payload
            ],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn observation(
        &self,
        trace_ref: &TraceRef,
        sequence: u64,
    ) -> PortResult<Option<TutorObservation>> {
        let conn = self.conn.lock().expect("state mutex");
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM typed_observations
                 WHERE trace_ref = ?1 AND sequence = ?2
                 ORDER BY source_surface LIMIT 1",
                params![trace_ref.as_str(), sequence],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        raw.map(|payload| {
            serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(format!("typed observation: {err}")))
        })
        .transpose()
    }

    async fn append_trace(&self, trace: &TraceRecord) -> PortResult<()> {
        let correlation_key = serde_json::to_string(&trace.correlation_key)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let correlation_sequence = i64::try_from(trace.sequence_for_lookup()).unwrap_or(i64::MAX);
        let conn = self.conn.lock().expect("state mutex");
        let existing: Option<(String, String, String, String, String, i64)> = conn
            .query_row(
                "SELECT trace_ref, correlation_key, source_surface, mode, outcome, created_at
                 FROM typed_traces WHERE trace_ref = ?1",
                params![trace.trace_ref.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        if let Some((existing_ref, key, surface, mode, outcome, at)) = existing {
            let stored = trace_from_columns(existing_ref, key, surface, mode, outcome, at)?;
            return if stored == *trace {
                Ok(())
            } else {
                Err(wa_domain::PortError::Invalid(
                    "conflicting trace append".to_owned(),
                ))
            };
        }
        let competing: Option<String> = conn
            .query_row(
                "SELECT trace_ref FROM typed_traces WHERE correlation_sequence = ?1 LIMIT 1",
                params![correlation_sequence],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        if competing.is_some() {
            return Err(wa_domain::PortError::Invalid(
                "two traces for one sequence".to_owned(),
            ));
        }
        conn.execute(
            "INSERT INTO typed_traces
             (trace_ref, correlation_key, correlation_kind, correlation_sequence,
              source_surface, mode, outcome, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                trace.trace_ref.as_str(),
                correlation_key,
                correlation_kind(trace),
                correlation_sequence,
                surface_name(trace.source_surface),
                mode_name(trace.mode),
                outcome_name(trace.outcome),
                trace.created_at.as_secs(),
            ],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn trace(&self, trace_ref: &TraceRef) -> PortResult<Option<TraceRecord>> {
        let conn = self.conn.lock().expect("state mutex");
        let stored: Option<(String, String, String, String, String, i64)> = conn
            .query_row(
                "SELECT trace_ref, correlation_key, source_surface, mode, outcome, created_at
                 FROM typed_traces WHERE trace_ref = ?1",
                params![trace_ref.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        stored
            .map(|(reference, key, surface, mode, outcome, at)| {
                trace_from_columns(reference, key, surface, mode, outcome, at)
            })
            .transpose()
    }

    async fn trace_for_sequence(&self, sequence: u64) -> PortResult<Option<TraceRecord>> {
        let conn = self.conn.lock().expect("state mutex");
        let stored: Option<(String, String, String, String, String, i64)> = conn
            .query_row(
                "SELECT trace_ref, correlation_key, source_surface, mode, outcome, created_at
                 FROM typed_traces WHERE correlation_sequence = ?1 ORDER BY trace_ref LIMIT 1",
                params![i64::try_from(sequence).unwrap_or(i64::MAX)],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        stored
            .map(|(reference, key, surface, mode, outcome, at)| {
                trace_from_columns(reference, key, surface, mode, outcome, at)
            })
            .transpose()
    }
}
