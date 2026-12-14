-- The member `claim_next` hands a thread to first, and when that turn
-- ends. See the Postgres twin.
ALTER TABLE maidan_thread_attributes
    ADD COLUMN preferred_claimant TEXT REFERENCES maidan_members(id) ON DELETE SET NULL;
ALTER TABLE maidan_thread_attributes ADD COLUMN prefer_until TEXT;
