-- Access to a team that ends by itself. Empty means that it has no end.
ALTER TABLE members ADD COLUMN ends_at BIGINT;
-- When the team was told that the end is near, so that it hears about it once.
ALTER TABLE members ADD COLUMN end_told_at BIGINT;
ALTER TABLE invites ADD COLUMN ends_at BIGINT;
