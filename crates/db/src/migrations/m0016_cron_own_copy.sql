-- Whether a scheduled job runs in a fresh copy of its container.
ALTER TABLE crons ADD COLUMN own_copy BOOLEAN NOT NULL DEFAULT FALSE;
