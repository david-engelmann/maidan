-- The Slack account a member answers questions from (Next 61). See the
-- Postgres twin.
CREATE TABLE maidan_slack_accounts (
    member_id TEXT PRIMARY KEY REFERENCES maidan_members(id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL REFERENCES maidan_workspaces(id) ON DELETE CASCADE,
    slack_user_id TEXT NOT NULL,
    request_id TEXT NOT NULL UNIQUE,
    requested_at TEXT NOT NULL,
    slack_team_id TEXT,
    confirmed_at TEXT
);
CREATE UNIQUE INDEX idx_slack_accounts_confirmed
    ON maidan_slack_accounts (workspace_id, slack_user_id) WHERE confirmed_at IS NOT NULL;
