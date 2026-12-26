-- The checks on a delivered commit are evidence; see the Postgres twin (0251).
ALTER TABLE maidan_pull_ci ADD COLUMN unproven TEXT DEFAULT 'workflows_unread'
    CHECK (unproven IN ('workflows_differ', 'no_actions_job', 'workflows_unread'));
ALTER TABLE maidan_review_packets ADD COLUMN after_checks INTEGER NOT NULL DEFAULT 0;

-- Whether the verdict sent the task back. A worker's `request_changes` is
-- kept and does not, so it ends no hand-off (0249's outcomes).
ALTER TABLE maidan_thread_review_verdicts ADD COLUMN sent_back BOOLEAN NOT NULL DEFAULT FALSE;

-- The checks on the advised commit, as last read. `maidan_pull_ci` holds the
-- head only, so a push would lose what an earlier commit's rerun said.
ALTER TABLE maidan_land_gate_advice ADD COLUMN ci_status TEXT;
CREATE INDEX idx_land_gate_advice_pull ON maidan_land_gate_advice (workspace_id, repo, pull_number);
