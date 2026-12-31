-- The state a deploy was in when it failed.
ALTER TABLE deploys ADD COLUMN failed_step TEXT;
