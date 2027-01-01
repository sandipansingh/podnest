-- A key without a person belongs to the team, and goes on working when its maker leaves.
-- Only for SQLite; PostgreSQL has one line in `mod.rs`.
-- SQLite cannot take NOT NULL away from a column, so the table is made again. Nothing refers to it.
CREATE TABLE api_keys_new (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id TEXT REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    permissions TEXT NOT NULL,
    project_id TEXT REFERENCES projects (id) ON DELETE CASCADE,
    expires_at BIGINT,
    last_used_at BIGINT,
    for_ai BOOLEAN NOT NULL DEFAULT FALSE
);
INSERT INTO api_keys_new (
    id, team_id, user_id, name, token_hash, permissions, project_id, expires_at, last_used_at,
    for_ai
)
SELECT
    id, team_id, user_id, name, token_hash, permissions, project_id, expires_at, last_used_at,
    for_ai
FROM api_keys;
DROP TABLE api_keys;
ALTER TABLE api_keys_new RENAME TO api_keys;
CREATE INDEX api_keys_team_id ON api_keys (team_id);
CREATE INDEX api_keys_user_id ON api_keys (user_id);
CREATE INDEX api_keys_project_id ON api_keys (project_id);
