-- A claimant whose provider ran out of quota let go of its task the same way
-- as one that gave up: the task was held back from it, and it went on being
-- offered others it could not run.
--
-- `no_capacity_until` is when `claim_next` may offer this member work again,
-- in this workspace (a member belongs to one). The member sets it itself, by
-- releasing a claim with `decline: "no_capacity"`; claiming a task directly
-- ends it. NULL, or a time past, holds nothing. It says nothing about which
-- account or credential ran out.
ALTER TABLE maidan_members ADD COLUMN IF NOT EXISTS no_capacity_until TIMESTAMPTZ;
