-- wa-state migration 0001: initial schema.
-- Migrations are numbered files, applied in order, never ad-hoc startup SQL.

CREATE TABLE IF NOT EXISTS seen_messages (
    id          TEXT PRIMARY KEY,
    received_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS topics (
    id      TEXT PRIMARY KEY,
    chat    TEXT NOT NULL,
    payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS topics_chat_idx ON topics(chat);

CREATE TABLE IF NOT EXISTS audit (
    id      TEXT PRIMARY KEY,
    at      INTEGER NOT NULL,
    payload TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS approvals (
    id      TEXT PRIMARY KEY,
    payload TEXT NOT NULL
);
