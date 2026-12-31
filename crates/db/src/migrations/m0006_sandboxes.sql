-- Short-lived containers for code that nobody checked, and what ran in them.
CREATE TABLE sandboxes (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    image TEXT NOT NULL,
    internet BOOLEAN NOT NULL,
    memory_mb BIGINT NOT NULL,
    minutes BIGINT NOT NULL,
    state TEXT NOT NULL,
    isolation TEXT,
    network_subnet TEXT,
    created_at BIGINT NOT NULL,
    started_at BIGINT,
    ends_at BIGINT,
    ended_at BIGINT,
    message TEXT
);
CREATE INDEX sandboxes_team_id ON sandboxes (team_id);
CREATE INDEX sandboxes_server_id ON sandboxes (server_id);
CREATE INDEX sandboxes_state ON sandboxes (state);

CREATE TABLE sandbox_runs (
    id TEXT NOT NULL PRIMARY KEY,
    sandbox_id TEXT NOT NULL REFERENCES sandboxes (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    what TEXT NOT NULL,
    input TEXT,
    seconds BIGINT NOT NULL,
    state TEXT NOT NULL,
    started_at BIGINT,
    finished_at BIGINT,
    exit_code BIGINT,
    message TEXT,
    output TEXT,
    is_base64 BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX sandbox_runs_sandbox_id ON sandbox_runs (sandbox_id);
