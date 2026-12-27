-- A transcript of what an agent did under one claim (Next 63). See the
-- Postgres twin.
ALTER TABLE maidan_workspaces ADD COLUMN run_records INTEGER NOT NULL DEFAULT 0;

CREATE TABLE maidan_run_records (
    lease_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    member_id TEXT NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    recorded_at TEXT NOT NULL
);
CREATE INDEX idx_run_records_thread ON maidan_run_records (thread_id);
CREATE INDEX idx_run_records_member ON maidan_run_records (member_id);
CREATE INDEX idx_run_records_sha ON maidan_run_records (sha256);
