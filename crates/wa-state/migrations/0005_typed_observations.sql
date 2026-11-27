-- wa-state migration 0005: append-only typed observations and trace headers.
-- No existing table changes. Raw WhatsApp identities are never stored here:
-- payload and correlation_key contain only opaque refs, labeled text and enums.

CREATE TABLE IF NOT EXISTS typed_observations (
    trace_ref       TEXT NOT NULL,
    sequence        INTEGER NOT NULL,
    source_surface  TEXT NOT NULL,
    payload         TEXT NOT NULL,
    PRIMARY KEY (trace_ref, sequence, source_surface)
);
CREATE INDEX IF NOT EXISTS typed_observations_sequence_idx
    ON typed_observations(sequence);

CREATE TABLE IF NOT EXISTS typed_traces (
    trace_ref               TEXT PRIMARY KEY,
    correlation_key         TEXT NOT NULL,
    correlation_kind        TEXT NOT NULL,
    correlation_sequence    INTEGER,
    source_surface          TEXT NOT NULL,
    mode                    TEXT NOT NULL,
    outcome                 TEXT NOT NULL,
    created_at              INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS typed_traces_correlation_idx
    ON typed_traces(correlation_kind, correlation_sequence);
CREATE INDEX IF NOT EXISTS typed_traces_created_idx
    ON typed_traces(created_at);
