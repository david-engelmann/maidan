-- Where the work on a task stands, as the last claim holder that wrote one
-- left it (Next 53). See the Postgres twin.
CREATE TABLE maidan_claim_checkpoints (
    thread_id TEXT PRIMARY KEY REFERENCES maidan_threads(id) ON DELETE CASCADE,
    written_by TEXT NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    lease_id TEXT NOT NULL,
    done TEXT,
    remaining TEXT,
    next_step TEXT,
    branch TEXT,
    head_sha TEXT,
    written_at TEXT NOT NULL
);
CREATE INDEX idx_claim_checkpoints_written_by ON maidan_claim_checkpoints (written_by);
