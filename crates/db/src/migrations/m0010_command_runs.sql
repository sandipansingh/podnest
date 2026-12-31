-- Commands that ran once in a fresh copy of an app, such as a database migration.
CREATE TABLE command_runs (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    job_id TEXT,
    command TEXT NOT NULL,
    limit_minutes BIGINT NOT NULL,
    state TEXT NOT NULL,
    version BIGINT,
    created_at BIGINT NOT NULL,
    started_at BIGINT,
    finished_at BIGINT,
    exit_code BIGINT,
    message TEXT,
    output TEXT
);
CREATE INDEX command_runs_service_id ON command_runs (service_id);
CREATE INDEX command_runs_state ON command_runs (state);
