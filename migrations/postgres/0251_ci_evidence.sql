-- The checks on a delivered commit are evidence (Open Work, Next 55).
-- `unproven` is why a success is not proof that the work passed: the change
-- edits the workflows, or no GitHub Actions job ran. A row read before this
-- migration says nothing either way, so it starts unproven, and the sweep's
-- next read of the pull request sets it.
ALTER TABLE maidan_pull_ci ADD COLUMN unproven TEXT DEFAULT 'workflows_unread'
    CHECK (unproven IN ('workflows_differ', 'no_actions_job', 'workflows_unread'));
-- A packet written because the checks finished, not by start_review.
ALTER TABLE maidan_review_packets ADD COLUMN after_checks BOOLEAN NOT NULL DEFAULT FALSE;
