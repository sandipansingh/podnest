-- What a scheduled job may do besides running at its time, and what came out of its runs.
ALTER TABLE crons ADD COLUMN part TEXT;
ALTER TABLE crons ADD COLUMN overlap BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE crons ADD COLUMN limit_minutes BIGINT NOT NULL DEFAULT 60;
ALTER TABLE crons ADD COLUMN next_at BIGINT;
CREATE INDEX crons_next_at ON crons (next_at);

CREATE TABLE cron_runs (
    id TEXT NOT NULL PRIMARY KEY,
    cron_id TEXT NOT NULL REFERENCES crons (id) ON DELETE CASCADE,
    job_id TEXT,
    reason TEXT NOT NULL,
    state TEXT NOT NULL,
    due_at BIGINT NOT NULL,
    started_at BIGINT,
    finished_at BIGINT,
    exit_code BIGINT,
    message TEXT,
    output TEXT
);
CREATE INDEX cron_runs_cron_id ON cron_runs (cron_id);
CREATE INDEX cron_runs_state ON cron_runs (state);
