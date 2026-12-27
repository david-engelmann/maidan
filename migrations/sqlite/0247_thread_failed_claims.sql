-- Claims of a task that came to nothing, in a row (Next 51). See the Postgres
-- twin.
ALTER TABLE maidan_threads
    ADD COLUMN failed_claims INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_threads_failed_claims ON maidan_threads (id) WHERE failed_claims > 0;

-- SQLite cannot alter a CHECK in place, and approval confirmations refer to
-- the gates table, so the column is swapped for one carrying the new CHECK, as
-- in 0227: add it, copy, drop the old one and rename.
ALTER TABLE maidan_approval_gates
    ADD COLUMN kind_next TEXT NOT NULL DEFAULT 'request'
    CHECK (kind_next IN ('request', 'review_round_cap', 'failed_claims'));
UPDATE maidan_approval_gates SET kind_next = kind;
ALTER TABLE maidan_approval_gates DROP COLUMN kind;
ALTER TABLE maidan_approval_gates RENAME COLUMN kind_next TO kind;
