-- One row for each claim that has ended (Next 64): who held which task, from
-- when to when, and how it ended. `maidan_threads` holds only the claim of
-- now, so the length of an earlier one was nowhere.
--
-- The database writes it, so no path that ends a claim can leave it out: a
-- release, a lapse, a takeover, a hand-off, a close, a send-back, a budget
-- stop and a removed member each clear or replace `claim_lease_id`.
--
-- A lapsed claim ended when its lease ran out, not when the reaper or the next
-- claimant noticed. `traced_at` is when its trace span was handed to the
-- collector, so two replicas never send one twice.
CREATE TABLE maidan_ended_claims (
    lease_id UUID PRIMARY KEY,
    thread_id UUID NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    member_id UUID NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    claimed_at TIMESTAMPTZ NOT NULL,
    acknowledged_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ NOT NULL,
    ended_as TEXT NOT NULL CHECK (ended_as IN ('released', 'lapsed', 'taken', 'closed')),
    traced_at TIMESTAMPTZ
);
CREATE INDEX idx_ended_claims_thread ON maidan_ended_claims (thread_id, claimed_at);
CREATE INDEX idx_ended_claims_member ON maidan_ended_claims (member_id);
CREATE INDEX idx_ended_claims_untraced ON maidan_ended_claims (ended_at) WHERE traced_at IS NULL;

CREATE FUNCTION maidan_record_ended_claim() RETURNS trigger AS $$
DECLARE
    closed BOOLEAN := NEW.state IN ('closed', 'archived');
    lapsed BOOLEAN := NOT closed AND COALESCE(OLD.assignment_expires_at <= NEW.updated_at, FALSE);
BEGIN
    INSERT INTO maidan_ended_claims
        (lease_id, thread_id, member_id, claimed_at, acknowledged_at, ended_at, ended_as)
    VALUES (
        OLD.claim_lease_id, OLD.id, OLD.assignee_id, OLD.claimed_at, OLD.work_started_at,
        CASE WHEN lapsed THEN OLD.assignment_expires_at ELSE NEW.updated_at END,
        CASE WHEN closed THEN 'closed'
             WHEN lapsed THEN 'lapsed'
             WHEN NEW.claim_lease_id IS NOT NULL THEN 'taken'
             ELSE 'released' END
    )
    ON CONFLICT (lease_id) DO NOTHING;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER maidan_threads_claim_ended AFTER UPDATE ON maidan_threads
    FOR EACH ROW WHEN (
        OLD.claim_lease_id IS NOT NULL
        AND OLD.assignee_id IS NOT NULL
        AND OLD.claimed_at IS NOT NULL
        AND NEW.claim_lease_id IS DISTINCT FROM OLD.claim_lease_id
    )
    EXECUTE FUNCTION maidan_record_ended_claim();
