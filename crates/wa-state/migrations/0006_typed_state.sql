-- wa-state migration 0006: typed session facts, evidence, local lifecycle facts
-- and fingerprint-bound approvals. Raw WhatsApp identity never appears in a
-- payload: chat/message keys are trusted local keys only (ADR-0035/0036).

CREATE TABLE IF NOT EXISTS typed_events (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    chat        TEXT NOT NULL,
    payload     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS typed_events_chat_idx ON typed_events(chat, id);

CREATE TABLE IF NOT EXISTS typed_evidence (
    chat            TEXT NOT NULL,
    evidence_ref    TEXT NOT NULL,
    payload         TEXT NOT NULL,
    PRIMARY KEY (chat, evidence_ref)
);

CREATE TABLE IF NOT EXISTS typed_fresh_lines (
    chat    TEXT PRIMARY KEY,
    at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS typed_approvals (
    approval_ref    TEXT PRIMARY KEY,
    chat            TEXT NOT NULL,
    payload         TEXT NOT NULL,
    status          TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS typed_approvals_chat_idx ON typed_approvals(chat, created_at);

CREATE TABLE IF NOT EXISTS typed_trace_attempts (
    trace_ref   TEXT NOT NULL,
    attempt     INTEGER NOT NULL,
    payload     TEXT NOT NULL,
    PRIMARY KEY (trace_ref, attempt)
);
