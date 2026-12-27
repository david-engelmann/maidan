-- When `claim_next` may offer this member work again after it released a claim
-- saying it has no capacity. See the Postgres twin.
ALTER TABLE maidan_members ADD COLUMN no_capacity_until TEXT;
