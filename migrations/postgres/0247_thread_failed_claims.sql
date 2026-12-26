-- Claims of a task that came to nothing, in a row (Next 51): a lapse, a
-- release with nothing to show, or `decline: "unworkable"`. At the limit
-- (maidan_types::MAX_FAILED_CLAIMS) the task is no longer offered and a person
-- is asked. Without it a task that kills its worker went round the queue
-- forever.
ALTER TABLE maidan_threads
    ADD COLUMN failed_claims INTEGER NOT NULL DEFAULT 0;

-- The reaper looks for tasks at the limit on every tick, and almost none are.
CREATE INDEX idx_threads_failed_claims ON maidan_threads (id) WHERE failed_claims > 0;

-- `failed_claims` is the server asking a person whether such a task goes back
-- to the queue.
ALTER TABLE maidan_approval_gates DROP CONSTRAINT IF EXISTS maidan_approval_gates_kind_check;
ALTER TABLE maidan_approval_gates ADD CONSTRAINT maidan_approval_gates_kind_check
    CHECK (kind IN ('request', 'review_round_cap', 'failed_claims'));
