-- Whether a scheduled job starts without a shell, in a fresh copy of its container.
ALTER TABLE crons ADD COLUMN no_shell BOOLEAN NOT NULL DEFAULT FALSE;
