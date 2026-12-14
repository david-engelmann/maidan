-- A re-review after a FIX-FIRST was handed to whichever seat asked first,
-- so the reviewer who blocked the change rarely saw the answer to its own
-- findings. A producer can now name the member `claim_next` hands the
-- thread to first, and when that turn ends: until `prefer_until`, no other
-- member is handed the thread while this one may take it. Losing the
-- member ends the preference with it.
ALTER TABLE maidan_thread_attributes
    ADD COLUMN IF NOT EXISTS preferred_claimant UUID REFERENCES maidan_members(id) ON DELETE SET NULL;
ALTER TABLE maidan_thread_attributes ADD COLUMN IF NOT EXISTS prefer_until TIMESTAMPTZ;
