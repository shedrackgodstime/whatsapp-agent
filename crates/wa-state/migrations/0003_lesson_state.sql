-- wa-state migration 0003: explicit tutor cursor per group.
-- The payload is written by the use case from verified turns, never by model text.

CREATE TABLE IF NOT EXISTS lesson_state (
    chat       TEXT PRIMARY KEY,
    payload    TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
