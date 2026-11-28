//! SQLite adapter. The domain never sees SQL or rusqlite types.

use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use wa_domain::error::PortResult;
use wa_domain::model::{AuditEvent, ChatId, MessageId, SkillId, Timestamp, Topic, TopicStatus};
use wa_domain::observation::{
    Approval, ApprovalFingerprint, ApprovalRef, ApprovalStatus as TypedApprovalStatus,
    CorrelationKey, EvidenceRecord, EvidenceRef, SourceSurface, TopicRef, TraceAttempt, TraceMode,
    TraceOutcome, TraceRecord, TraceRef, TutorObservation, TypedSessionEvent,
};
use wa_domain::ports::{ObservationStore, ObservedEvent, TypedStateRepository};

const MIGRATION_0001: &str = include_str!("../migrations/0001_init.sql");
const MIGRATION_0002: &str = include_str!("../migrations/0002_conversation_turns.sql");
const MIGRATION_0003: &str = include_str!("../migrations/0003_lesson_state.sql");
const MIGRATION_0004: &str = include_str!("../migrations/0004_tutor_sessions.sql");
const MIGRATION_0005: &str = include_str!("../migrations/0005_typed_observations.sql");
const MIGRATION_0006: &str = include_str!("../migrations/0006_typed_state.sql");

/// SQLite stores sequence keys as `INTEGER`. Values beyond `i64` are clamped
/// instead of wrapping or failing the whole observation.
fn sqlite_sequence(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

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
        let applied: i64 = conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 6",
            [],
            |row| row.get(0),
        )?;
        if applied == 0 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_0006)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (6, 0)",
                [],
            )?;
            tx.commit()?;
        }
        Ok(())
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

fn insert_attempt(
    conn: &Connection,
    trace_ref: &TraceRef,
    attempt: &TraceAttempt,
) -> PortResult<()> {
    let payload = serde_json::to_string(attempt)
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    let existing: Option<String> = conn
        .query_row(
            "SELECT payload FROM typed_trace_attempts WHERE trace_ref = ?1 AND attempt = ?2",
            params![trace_ref.as_str(), attempt.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    if let Some(existing) = existing {
        return if existing == payload {
            Ok(())
        } else {
            Err(wa_domain::PortError::Invalid(
                "conflicting trace attempt".to_owned(),
            ))
        };
    }
    conn.execute(
        "INSERT INTO typed_trace_attempts (trace_ref, attempt, payload) VALUES (?1, ?2, ?3)",
        params![trace_ref.as_str(), attempt.attempt, payload],
    )
    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    Ok(())
}

fn trace_from_columns(
    conn: &Connection,
    trace_ref: String,
    correlation_key: String,
    source_surface: String,
    mode: String,
    outcome: String,
    created_at: i64,
) -> PortResult<TraceRecord> {
    let mut stmt = conn
        .prepare("SELECT payload FROM typed_trace_attempts WHERE trace_ref = ?1 ORDER BY attempt")
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    let rows = stmt
        .query_map(params![&trace_ref], |row| row.get::<_, String>(0))
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    let mut attempts = Vec::new();
    for row in rows {
        let payload = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        attempts.push(
            serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(format!("stored attempt: {err}")))?,
        );
    }
    Ok(TraceRecord {
        trace_ref: stored_trace_ref(&trace_ref)?,
        correlation_key: serde_json::from_str(&correlation_key)
            .map_err(|err| wa_domain::PortError::Backend(format!("stored correlation: {err}")))?,
        source_surface: parse_surface(&source_surface)?,
        mode: parse_mode(&mode)?,
        outcome: parse_outcome(&outcome)?,
        created_at: Timestamp::from_secs(created_at),
        attempts,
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
                    sqlite_sequence(observation.sequence),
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
                sqlite_sequence(observation.sequence),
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
                params![trace_ref.as_str(), sqlite_sequence(sequence)],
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
        let correlation_sequence = sqlite_sequence(trace.sequence_for_lookup());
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
            let mut stored =
                trace_from_columns(&conn, existing_ref, key, surface, mode, outcome, at)?;
            stored.attempts.clear();
            let incoming_header = TraceRecord {
                attempts: Vec::new(),
                ..trace.clone()
            };
            if stored != incoming_header {
                return Err(wa_domain::PortError::Invalid(
                    "conflicting trace append".to_owned(),
                ));
            }
            for attempt in &trace.attempts {
                insert_attempt(&conn, &trace.trace_ref, attempt)?;
            }
            return Ok(());
        }
        let competing: Option<String> = conn
            .query_row(
                "SELECT trace_ref FROM typed_traces WHERE correlation_key = ?1 LIMIT 1",
                params![correlation_key.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        if competing.is_some() {
            return Err(wa_domain::PortError::Invalid(
                "two traces for one correlation key".to_owned(),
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
        for attempt in &trace.attempts {
            insert_attempt(&conn, &trace.trace_ref, attempt)?;
        }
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
                trace_from_columns(&conn, reference, key, surface, mode, outcome, at)
            })
            .transpose()
    }

    async fn trace_for_sequence(&self, sequence: u64) -> PortResult<Option<TraceRecord>> {
        let conn = self.conn.lock().expect("state mutex");
        let stored: Option<(String, String, String, String, String, i64)> = conn
            .query_row(
                "SELECT trace_ref, correlation_key, source_surface, mode, outcome, created_at
                 FROM typed_traces WHERE correlation_sequence = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![sqlite_sequence(sequence)],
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
                trace_from_columns(&conn, reference, key, surface, mode, outcome, at)
            })
            .transpose()
    }

    async fn append_attempt(&self, trace_ref: &TraceRef, attempt: &TraceAttempt) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM typed_traces WHERE trace_ref = ?1",
                params![trace_ref.as_str()],
                |_| Ok(true),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?
            .unwrap_or(false);
        if !exists {
            return Err(wa_domain::PortError::NotFound(
                "trace for attempt".to_owned(),
            ));
        }
        insert_attempt(&conn, trace_ref, attempt)
    }
}

fn typed_approval_status(status: TypedApprovalStatus) -> PortResult<String> {
    let encoded = serde_json::to_string(&status)
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    Ok(encoded.trim_matches('"').to_owned())
}

fn transition_typed_approval(
    conn: &Connection,
    approval_ref: &ApprovalRef,
    fingerprint: &ApprovalFingerprint,
    target: TypedApprovalStatus,
) -> PortResult<Option<Approval>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT payload FROM typed_approvals WHERE approval_ref = ?1",
            params![approval_ref.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut approval: Approval =
        serde_json::from_str(&raw).map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    if approval.status != TypedApprovalStatus::Pending
        || !approval.integrity_ok()
        || approval.fingerprint != *fingerprint
    {
        return Ok(None);
    }
    approval.status = target;
    if matches!(
        target,
        TypedApprovalStatus::Granted | TypedApprovalStatus::Consumed
    ) {
        let now: i64 = conn
            .query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |row| {
                row.get(0)
            })
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        approval.consumed_at = Some(Timestamp::from_secs(now));
    }
    let payload = serde_json::to_string(&approval)
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    conn.execute(
        "UPDATE typed_approvals SET payload = ?1, status = ?2 WHERE approval_ref = ?3",
        params![
            payload,
            typed_approval_status(target)?,
            approval_ref.as_str()
        ],
    )
    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
    Ok(Some(approval))
}

#[async_trait]
impl TypedStateRepository for SqliteState {
    async fn ping(&self) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.query_row("SELECT 1", [], |_| Ok(()))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn is_duplicate(&self, message: &MessageId) -> PortResult<bool> {
        let conn = self.conn.lock().expect("state mutex");
        let found = conn
            .query_row(
                "SELECT 1 FROM seen_messages WHERE id = ?1",
                params![message.as_str()],
                |_| Ok(()),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(found.is_some())
    }

    async fn mark_seen(&self, event: &ObservedEvent) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT OR IGNORE INTO seen_messages (id, received_at) VALUES (?1, ?2)",
            params![
                event.raw.message.as_str(),
                event.observation.observed_at.as_secs()
            ],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn append_typed_events(
        &self,
        chat: &ChatId,
        events: &[TypedSessionEvent],
    ) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        for event in events {
            let payload = serde_json::to_string(event)
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            conn.execute(
                "INSERT INTO typed_events (chat, payload) VALUES (?1, ?2)",
                params![chat.as_str(), payload],
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        }
        Ok(())
    }

    async fn typed_events(
        &self,
        chat: &ChatId,
        limit: usize,
    ) -> PortResult<Vec<TypedSessionEvent>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM typed_events WHERE chat = ?1 ORDER BY id DESC LIMIT ?2")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map(
                params![chat.as_str(), i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut events = Vec::new();
        for row in rows {
            let payload = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            events.push(
                serde_json::from_str(&payload)
                    .map_err(|err| wa_domain::PortError::Backend(format!("typed event: {err}")))?,
            );
        }
        events.reverse();
        Ok(events)
    }

    async fn append_evidence(&self, chat: &ChatId, records: &[EvidenceRecord]) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        for record in records {
            let reference = record.evidence_ref.as_str();
            let payload = serde_json::to_string(record)
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            let existing: Option<String> = conn
                .query_row(
                    "SELECT payload FROM typed_evidence WHERE chat = ?1 AND evidence_ref = ?2",
                    params![chat.as_str(), reference],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            if let Some(existing) = existing {
                if existing != payload {
                    return Err(wa_domain::PortError::Invalid(
                        "conflicting evidence append".to_owned(),
                    ));
                }
                continue;
            }
            conn.execute(
                "INSERT INTO typed_evidence (chat, evidence_ref, payload) VALUES (?1, ?2, ?3)",
                params![chat.as_str(), reference, payload],
            )
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        }
        Ok(())
    }

    async fn evidence(
        &self,
        chat: &ChatId,
        refs: &[EvidenceRef],
    ) -> PortResult<Vec<EvidenceRecord>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut records = Vec::new();
        for reference in refs {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT payload FROM typed_evidence WHERE chat = ?1 AND evidence_ref = ?2",
                    params![chat.as_str(), reference.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            if let Some(raw) = raw {
                records.push(serde_json::from_str(&raw).map_err(|err| {
                    wa_domain::PortError::Backend(format!("stored evidence: {err}"))
                })?);
            }
        }
        Ok(records)
    }

    async fn last_fresh_line(&self, chat: &ChatId) -> PortResult<Option<Timestamp>> {
        let conn = self.conn.lock().expect("state mutex");
        let at: Option<i64> = conn
            .query_row(
                "SELECT at FROM typed_fresh_lines WHERE chat = ?1",
                params![chat.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(at.map(Timestamp::from_secs))
    }

    async fn record_fresh_line(&self, chat: &ChatId, at: Timestamp) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        conn.execute(
            "INSERT INTO typed_fresh_lines (chat, at) VALUES (?1, ?2)
             ON CONFLICT(chat) DO UPDATE SET at = excluded.at",
            params![chat.as_str(), at.as_secs()],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn topic_by_ref(&self, topic_ref: &TopicRef) -> PortResult<Option<Topic>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM topics")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        for row in rows {
            let payload = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            let topic: Topic = serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(format!("stored topic: {err}")))?;
            if wa_domain::observation::topic_ref_for(&topic.id) == *topic_ref {
                return Ok(Some(topic));
            }
        }
        Ok(None)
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
            topics.push(
                serde_json::from_str(&payload)
                    .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?,
            );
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

    async fn save_approval(&self, approval: &Approval) -> PortResult<()> {
        let conn = self.conn.lock().expect("state mutex");
        let payload = serde_json::to_string(approval)
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        conn.execute(
            "INSERT INTO typed_approvals (approval_ref, chat, payload, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(approval_ref) DO UPDATE SET
                chat = excluded.chat, payload = excluded.payload,
                status = excluded.status, created_at = excluded.created_at",
            params![
                approval.approval_ref.as_str(),
                approval.chat_ref.as_str(),
                payload,
                typed_approval_status(approval.status)?,
                approval.created_at.as_secs(),
            ],
        )
        .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        Ok(())
    }

    async fn approval(&self, approval_ref: &ApprovalRef) -> PortResult<Option<Approval>> {
        let conn = self.conn.lock().expect("state mutex");
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM typed_approvals WHERE approval_ref = ?1",
                params![approval_ref.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        raw.map(|payload| {
            serde_json::from_str(&payload)
                .map_err(|err| wa_domain::PortError::Backend(format!("stored approval: {err}")))
        })
        .transpose()
    }

    async fn list_approvals(&self) -> PortResult<Vec<Approval>> {
        let conn = self.conn.lock().expect("state mutex");
        let mut stmt = conn
            .prepare("SELECT payload FROM typed_approvals ORDER BY created_at, approval_ref")
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
        let mut approvals = Vec::new();
        for row in rows {
            let payload = row.map_err(|err| wa_domain::PortError::Backend(err.to_string()))?;
            approvals.push(
                serde_json::from_str(&payload).map_err(|err| {
                    wa_domain::PortError::Backend(format!("stored approval: {err}"))
                })?,
            );
        }
        Ok(approvals)
    }

    async fn consume_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>> {
        let conn = self.conn.lock().expect("state mutex");
        transition_typed_approval(
            &conn,
            approval_ref,
            fingerprint,
            TypedApprovalStatus::Granted,
        )
    }

    async fn deny_approval(
        &self,
        approval_ref: &ApprovalRef,
        fingerprint: &ApprovalFingerprint,
    ) -> PortResult<Option<Approval>> {
        let conn = self.conn.lock().expect("state mutex");
        transition_typed_approval(
            &conn,
            approval_ref,
            fingerprint,
            TypedApprovalStatus::Denied,
        )
    }
}
