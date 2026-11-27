-- wa-state migration 0004: durable driver sessions and their event stream.
-- Sequences are assigned by the adapter per chat; IDs, chat, and sequence in
-- incoming events are never trusted.

CREATE TABLE IF NOT EXISTS tutor_sessions (
    chat       TEXT PRIMARY KEY,
    payload    TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS session_events (
    id      TEXT PRIMARY KEY,
    chat    TEXT NOT NULL,
    seq     INTEGER NOT NULL,
    at      INTEGER NOT NULL,
    payload TEXT NOT NULL,
    UNIQUE(chat, seq)
);
CREATE INDEX IF NOT EXISTS session_events_chat_seq_idx ON session_events(chat, seq);
