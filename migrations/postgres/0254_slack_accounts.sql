-- The Slack account a member answers questions from (Next 61). The member asks
-- for the link while signed in, and whoever holds the Slack account confirms it
-- with a button only that account is sent. Until then `confirmed_at` is empty
-- and nothing clicked in Slack counts as the member's.
CREATE TABLE maidan_slack_accounts (
    member_id UUID PRIMARY KEY REFERENCES maidan_members(id) ON DELETE CASCADE,
    workspace_id UUID NOT NULL REFERENCES maidan_workspaces(id) ON DELETE CASCADE,
    slack_user_id TEXT NOT NULL,
    -- Names this request in the button, so an older button confirms nothing.
    request_id UUID NOT NULL UNIQUE,
    requested_at TIMESTAMPTZ NOT NULL,
    slack_team_id TEXT,
    confirmed_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX idx_slack_accounts_confirmed
    ON maidan_slack_accounts (workspace_id, slack_user_id) WHERE confirmed_at IS NOT NULL;
