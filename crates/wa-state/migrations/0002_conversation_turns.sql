-- wa-state migration 0002: bounded per-chat conversation history.
-- Speaker labels are written by the use case from verified transport events.

CREATE TABLE IF NOT EXISTS turns (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    chat     TEXT NOT NULL,
    speaker  TEXT NOT NULL,
    text     TEXT NOT NULL,
    at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS turns_chat_idx ON turns(chat, id);
