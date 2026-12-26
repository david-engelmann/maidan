-- What an agent did between its claim and its result, kept beside the claim
-- (Next 63). Off until the workspace turns it on. The transcript itself is an
-- artifact; this row says which claim it belongs to, and it is what makes the
-- artifact readable only to whoever may read the thread.
ALTER TABLE maidan_workspaces ADD COLUMN run_records BOOLEAN NOT NULL DEFAULT FALSE;

-- `lease_id` is a claim's fencing token and is never returned.
CREATE TABLE maidan_run_records (
    lease_id UUID PRIMARY KEY,
    thread_id UUID NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    member_id UUID NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    recorded_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX idx_run_records_thread ON maidan_run_records (thread_id);
CREATE INDEX idx_run_records_member ON maidan_run_records (member_id);
CREATE INDEX idx_run_records_sha ON maidan_run_records (sha256);
