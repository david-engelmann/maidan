-- One row for each claim that has ended (Next 64), written by the database.
-- See the Postgres twin.
CREATE TABLE maidan_ended_claims (
    lease_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    member_id TEXT NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    claimed_at TEXT NOT NULL,
    acknowledged_at TEXT,
    ended_at TEXT NOT NULL,
    ended_as TEXT NOT NULL CHECK (ended_as IN ('released', 'lapsed', 'taken', 'closed')),
    traced_at TEXT
);
CREATE INDEX idx_ended_claims_thread ON maidan_ended_claims (thread_id, claimed_at);
CREATE INDEX idx_ended_claims_member ON maidan_ended_claims (member_id);
CREATE INDEX idx_ended_claims_untraced ON maidan_ended_claims (ended_at) WHERE traced_at IS NULL;

CREATE TRIGGER maidan_threads_claim_ended
AFTER UPDATE ON maidan_threads
WHEN OLD.claim_lease_id IS NOT NULL
    AND OLD.assignee_id IS NOT NULL
    AND OLD.claimed_at IS NOT NULL
    AND NEW.claim_lease_id IS NOT OLD.claim_lease_id
BEGIN
    INSERT INTO maidan_ended_claims
        (lease_id, thread_id, member_id, claimed_at, acknowledged_at, ended_at, ended_as)
    SELECT OLD.claim_lease_id, OLD.id, OLD.assignee_id, OLD.claimed_at, OLD.work_started_at,
        CASE WHEN NEW.state NOT IN ('closed', 'archived')
                  AND OLD.assignment_expires_at <= NEW.updated_at
             THEN OLD.assignment_expires_at ELSE NEW.updated_at END,
        CASE WHEN NEW.state IN ('closed', 'archived') THEN 'closed'
             WHEN OLD.assignment_expires_at <= NEW.updated_at THEN 'lapsed'
             WHEN NEW.claim_lease_id IS NOT NULL THEN 'taken'
             ELSE 'released' END
    WHERE TRUE
    ON CONFLICT (lease_id) DO NOTHING;
END;
