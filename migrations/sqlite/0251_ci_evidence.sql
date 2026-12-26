-- The checks on a delivered commit are evidence; see the Postgres twin (0251).
ALTER TABLE maidan_pull_ci ADD COLUMN unproven TEXT DEFAULT 'workflows_unread'
    CHECK (unproven IN ('workflows_differ', 'no_actions_job', 'workflows_unread'));
ALTER TABLE maidan_review_packets ADD COLUMN after_checks INTEGER NOT NULL DEFAULT 0;
