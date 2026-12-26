-- Advice at the land gate, kept as it was given; see the Postgres twin.
CREATE TABLE maidan_land_gate_advice (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id     TEXT NOT NULL REFERENCES maidan_workspaces(id) ON DELETE CASCADE,
    thread_id        TEXT NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    asked_by         TEXT REFERENCES maidan_members(id) ON DELETE SET NULL,
    asked_actor_id   TEXT,
    provider         TEXT NOT NULL,
    model            TEXT NOT NULL,
    land             TEXT NOT NULL CHECK (land IN ('green', 'amber', 'red')),
    reasons          TEXT NOT NULL,
    answers          TEXT NOT NULL,
    questions_sha256 TEXT NOT NULL,
    packet_sha256    TEXT NOT NULL,
    repo             TEXT,
    pull_number      INTEGER,
    head_sha         TEXT,
    key_source       TEXT NOT NULL,
    input_tokens     INTEGER NOT NULL,
    output_tokens    INTEGER NOT NULL,
    latency_ms       INTEGER NOT NULL,
    recorded_at      TEXT NOT NULL
);
CREATE INDEX idx_land_gate_advice_thread ON maidan_land_gate_advice (thread_id, id);
CREATE INDEX idx_land_gate_advice_workspace ON maidan_land_gate_advice (workspace_id, id);
