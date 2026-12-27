-- Where the work on a task stands, as the last claim holder that wrote one
-- left it (Next 53). One row a thread: a checkpoint replaces the last, and it
-- outlives the claim, so whoever takes the task next starts from it. A lapsed
-- lease used to lose everything its worker had not posted.
--
-- `lease_id` is the claim it was written under. It says whether the holder of
-- today wrote it, and is never returned.
CREATE TABLE maidan_claim_checkpoints (
    thread_id UUID PRIMARY KEY REFERENCES maidan_threads(id) ON DELETE CASCADE,
    written_by UUID NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    lease_id UUID NOT NULL,
    done TEXT,
    remaining TEXT,
    next_step TEXT,
    branch TEXT,
    head_sha TEXT,
    written_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX idx_claim_checkpoints_written_by ON maidan_claim_checkpoints (written_by);
