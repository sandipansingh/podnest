-- People and access

CREATE TABLE users (
    id TEXT NOT NULL PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    password_hash TEXT,
    totp_sealed TEXT,
    disabled_at BIGINT
);

CREATE TABLE sessions (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    ip TEXT,
    user_agent TEXT,
    last_seen_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX sessions_user_id ON sessions (user_id);

CREATE TABLE passkeys (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    credential_id TEXT NOT NULL UNIQUE,
    public_key TEXT NOT NULL,
    name TEXT NOT NULL,
    last_used_at BIGINT
);
CREATE INDEX passkeys_user_id ON passkeys (user_id);

CREATE TABLE linked_accounts (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    subject TEXT NOT NULL,
    UNIQUE (provider, subject)
);
CREATE INDEX linked_accounts_user_id ON linked_accounts (user_id);

CREATE TABLE teams (
    id TEXT NOT NULL PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    require_sso BOOLEAN NOT NULL DEFAULT FALSE,
    logo TEXT,
    colors TEXT
);

CREATE TABLE roles (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT REFERENCES teams (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    permissions TEXT NOT NULL,
    built_in BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX roles_team_id ON roles (team_id);

CREATE TABLE projects (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id),
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    icon TEXT,
    deleted_at BIGINT,
    UNIQUE (team_id, slug)
);

CREATE TABLE environments (
    id TEXT NOT NULL PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    locked BOOLEAN NOT NULL DEFAULT FALSE,
    network_subnet TEXT UNIQUE,
    deleted_at BIGINT
);
CREATE INDEX environments_project_id ON environments (project_id);

CREATE TABLE members (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role_id TEXT NOT NULL REFERENCES roles (id),
    project_id TEXT REFERENCES projects (id) ON DELETE CASCADE,
    environment_id TEXT REFERENCES environments (id) ON DELETE CASCADE
);
CREATE INDEX members_team_id ON members (team_id);
CREATE INDEX members_user_id ON members (user_id);
CREATE INDEX members_role_id ON members (role_id);
CREATE INDEX members_project_id ON members (project_id);
CREATE INDEX members_environment_id ON members (environment_id);
CREATE UNIQUE INDEX members_once ON members (team_id, user_id, COALESCE(project_id, ''), COALESCE(environment_id, ''));

CREATE TABLE invites (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    email TEXT NOT NULL,
    role_id TEXT NOT NULL REFERENCES roles (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    expires_at BIGINT NOT NULL,
    used_at BIGINT
);
CREATE INDEX invites_team_id ON invites (team_id);
CREATE INDEX invites_role_id ON invites (role_id);

CREATE TABLE sso_connections (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    settings_sealed TEXT NOT NULL,
    domains TEXT NOT NULL DEFAULT '[]',
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE INDEX sso_connections_team_id ON sso_connections (team_id);

CREATE TABLE scim_tokens (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    last_used_at BIGINT
);
CREATE INDEX scim_tokens_team_id ON scim_tokens (team_id);

CREATE TABLE scim_users (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- Written in lower case, so both databases compare it the same way.
    user_name TEXT NOT NULL CHECK (user_name = LOWER(user_name)),
    email TEXT NOT NULL,
    external_id TEXT,
    display_name TEXT,
    given_name TEXT,
    family_name TEXT,
    created_account BOOLEAN NOT NULL DEFAULT FALSE,
    UNIQUE (team_id, user_id),
    UNIQUE (team_id, user_name)
);
CREATE INDEX scim_users_user_id ON scim_users (user_id);

CREATE TABLE scim_groups (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    external_id TEXT,
    role_id TEXT REFERENCES roles (id) ON DELETE SET NULL,
    UNIQUE (team_id, name)
);
CREATE INDEX scim_groups_role_id ON scim_groups (role_id);

CREATE TABLE scim_group_members (
    id TEXT NOT NULL PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES scim_groups (id) ON DELETE CASCADE,
    scim_user_id TEXT NOT NULL REFERENCES scim_users (id) ON DELETE CASCADE,
    UNIQUE (group_id, scim_user_id)
);
CREATE INDEX scim_group_members_scim_user_id ON scim_group_members (scim_user_id);

CREATE TABLE api_keys (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    permissions TEXT NOT NULL,
    project_id TEXT REFERENCES projects (id) ON DELETE CASCADE,
    expires_at BIGINT,
    last_used_at BIGINT,
    for_ai BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX api_keys_team_id ON api_keys (team_id);
CREATE INDEX api_keys_user_id ON api_keys (user_id);
CREATE INDEX api_keys_project_id ON api_keys (project_id);

CREATE TABLE limits (
    id TEXT NOT NULL PRIMARY KEY,
    scope_type TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    cpu_milli BIGINT,
    memory_mb BIGINT,
    disk_mb BIGINT,
    services_max BIGINT,
    UNIQUE (scope_type, scope_id)
);

-- Servers and connections

CREATE TABLE servers (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT REFERENCES teams (id),
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    host TEXT,
    port BIGINT,
    username TEXT,
    key_sealed TEXT,
    roles TEXT NOT NULL DEFAULT '["run","build"]',
    builds_at_once BIGINT NOT NULL DEFAULT 1,
    status TEXT NOT NULL,
    last_seen_at BIGINT
);
CREATE INDEX servers_team_id ON servers (team_id);

CREATE TABLE connections (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    provider TEXT NOT NULL,
    name TEXT NOT NULL,
    settings_sealed TEXT NOT NULL,
    status TEXT NOT NULL
);
CREATE INDEX connections_team_id ON connections (team_id);

CREATE TABLE notification_targets (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    name TEXT NOT NULL,
    settings_sealed TEXT NOT NULL,
    events TEXT NOT NULL
);
CREATE INDEX notification_targets_team_id ON notification_targets (team_id);

CREATE TABLE templates (
    id TEXT NOT NULL PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    source TEXT NOT NULL,
    license TEXT NOT NULL,
    definition TEXT NOT NULL,
    checked_at BIGINT,
    check_result TEXT
);

-- Projects and services

CREATE TABLE services (
    id TEXT NOT NULL PRIMARY KEY,
    environment_id TEXT NOT NULL REFERENCES environments (id) ON DELETE CASCADE,
    server_id TEXT NOT NULL REFERENCES servers (id),
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    settings TEXT NOT NULL DEFAULT '{}',
    live_deploy_id TEXT{live_deploy},
    auto_deploy_paused_at BIGINT,
    version TEXT,
    deleted_at BIGINT
);
CREATE INDEX services_environment_id ON services (environment_id);
CREATE INDEX services_server_id ON services (server_id);
CREATE INDEX services_live_deploy_id ON services (live_deploy_id);

CREATE TABLE service_servers (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    server_id TEXT NOT NULL REFERENCES servers (id),
    replicas BIGINT NOT NULL DEFAULT 1,
    UNIQUE (service_id, server_id)
);
CREATE INDEX service_servers_server_id ON service_servers (server_id);

CREATE TABLE sources (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL UNIQUE REFERENCES services (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    connection_id TEXT REFERENCES connections (id) ON DELETE SET NULL,
    repo TEXT,
    branch TEXT,
    tag_pattern TEXT,
    root_dir TEXT NOT NULL DEFAULT '',
    watch_paths TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX sources_connection_id ON sources (connection_id);

CREATE TABLE certificates (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    chain TEXT NOT NULL,
    key_sealed TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX certificates_team_id ON certificates (team_id);

CREATE TABLE domains (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    host TEXT NOT NULL UNIQUE,
    path TEXT NOT NULL DEFAULT '/',
    port BIGINT,
    redirect_to TEXT,
    certificate_id TEXT REFERENCES certificates (id) ON DELETE SET NULL,
    headers TEXT NOT NULL DEFAULT '{}',
    access_rules TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL
);
CREATE INDEX domains_service_id ON domains (service_id);
CREATE INDEX domains_certificate_id ON domains (certificate_id);

CREATE TABLE env_vars (
    id TEXT NOT NULL PRIMARY KEY,
    scope_type TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    name TEXT NOT NULL,
    value_sealed TEXT NOT NULL,
    secret BOOLEAN NOT NULL DEFAULT TRUE,
    build_time BOOLEAN NOT NULL DEFAULT TRUE,
    UNIQUE (scope_type, scope_id, name)
);

CREATE TABLE volumes (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    mount_path TEXT NOT NULL,
    kind TEXT NOT NULL,
    marker_id TEXT,
    deleted_at BIGINT
);
CREATE INDEX volumes_service_id ON volumes (service_id);

CREATE TABLE tags (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    UNIQUE (team_id, name)
);

CREATE TABLE service_tags (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    tag_id TEXT NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    UNIQUE (service_id, tag_id)
);
CREATE INDEX service_tags_tag_id ON service_tags (tag_id);

CREATE TABLE crons (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT REFERENCES services (id) ON DELETE CASCADE,
    server_id TEXT REFERENCES servers (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    schedule TEXT NOT NULL,
    time_zone TEXT NOT NULL DEFAULT 'UTC',
    command TEXT NOT NULL,
    run_if_missed BOOLEAN NOT NULL DEFAULT FALSE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE INDEX crons_service_id ON crons (service_id);
CREATE INDEX crons_server_id ON crons (server_id);

-- Data and backups

CREATE TABLE databases (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL UNIQUE REFERENCES services (id) ON DELETE CASCADE,
    engine TEXT NOT NULL,
    version TEXT NOT NULL,
    username TEXT,
    password_sealed TEXT,
    next_password_sealed TEXT,
    database_name TEXT,
    public_port BIGINT,
    tls BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE backup_stores (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    settings_sealed TEXT NOT NULL
);
CREATE INDEX backup_stores_team_id ON backup_stores (team_id);

CREATE TABLE backup_plans (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT REFERENCES services (id) ON DELETE CASCADE,
    store_id TEXT NOT NULL REFERENCES backup_stores (id),
    schedule TEXT NOT NULL,
    time_zone TEXT NOT NULL DEFAULT 'UTC',
    keep_count BIGINT,
    keep_days BIGINT,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE INDEX backup_plans_service_id ON backup_plans (service_id);
CREATE INDEX backup_plans_store_id ON backup_plans (store_id);

CREATE TABLE backups (
    id TEXT NOT NULL PRIMARY KEY,
    plan_id TEXT REFERENCES backup_plans (id) ON DELETE SET NULL,
    service_id TEXT REFERENCES services (id) ON DELETE SET NULL,
    store_id TEXT NOT NULL REFERENCES backup_stores (id),
    state TEXT NOT NULL,
    size_bytes BIGINT,
    checksum TEXT,
    location TEXT,
    reason TEXT NOT NULL,
    verified_at BIGINT,
    verify_result TEXT,
    expires_at BIGINT
);
CREATE INDEX backups_plan_id ON backups (plan_id);
CREATE INDEX backups_service_id ON backups (service_id);
CREATE INDEX backups_store_id ON backups (store_id);

-- Deploys

CREATE TABLE deploys (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    number BIGINT NOT NULL,
    state TEXT NOT NULL,
    reason TEXT,
    commit_sha TEXT,
    commit_message TEXT,
    branch TEXT,
    image TEXT,
    url_id TEXT NOT NULL UNIQUE,
    env_sealed TEXT,
    settings TEXT NOT NULL DEFAULT '{}',
    trigger TEXT NOT NULL,
    actor_id TEXT,
    tries BIGINT NOT NULL DEFAULT 0,
    schema_before TEXT,
    schema_after TEXT,
    database_backup_id TEXT REFERENCES backups (id) ON DELETE SET NULL,
    started_at BIGINT,
    ready_at BIGINT,
    live_at BIGINT,
    UNIQUE (service_id, number)
);
CREATE INDEX deploys_database_backup_id ON deploys (database_backup_id);

CREATE TABLE build_logs (
    id TEXT NOT NULL PRIMARY KEY,
    deploy_id TEXT NOT NULL REFERENCES deploys (id) ON DELETE CASCADE,
    sequence BIGINT NOT NULL,
    at BIGINT NOT NULL,
    stream TEXT NOT NULL,
    line TEXT NOT NULL,
    UNIQUE (deploy_id, sequence)
);

CREATE TABLE previews (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    environment_id TEXT NOT NULL REFERENCES environments (id) ON DELETE CASCADE,
    pull_request BIGINT NOT NULL,
    branch TEXT NOT NULL,
    closed_at BIGINT
);
CREATE INDEX previews_service_id ON previews (service_id);
CREATE INDEX previews_environment_id ON previews (environment_id);

CREATE TABLE deploy_hooks (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    last_used_at BIGINT
);
CREATE INDEX deploy_hooks_service_id ON deploy_hooks (service_id);

CREATE TABLE alerts (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    service_id TEXT REFERENCES services (id) ON DELETE CASCADE,
    server_id TEXT REFERENCES servers (id) ON DELETE CASCADE,
    rule TEXT NOT NULL,
    state TEXT NOT NULL,
    opened_at BIGINT NOT NULL,
    closed_at BIGINT
);
CREATE INDEX alerts_team_id ON alerts (team_id);
CREATE INDEX alerts_service_id ON alerts (service_id);
CREATE INDEX alerts_server_id ON alerts (server_id);

-- Shared base

CREATE TABLE jobs (
    id TEXT NOT NULL PRIMARY KEY,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    group_key TEXT,
    state TEXT NOT NULL,
    tries BIGINT NOT NULL DEFAULT 0,
    worker TEXT,
    run_at BIGINT NOT NULL,
    claimed_at BIGINT,
    heartbeat_at BIGINT,
    finished_at BIGINT,
    error TEXT
);
CREATE INDEX jobs_server_id ON jobs (server_id);
CREATE INDEX jobs_state_run_at ON jobs (state, run_at);
CREATE INDEX jobs_group_key ON jobs (group_key);

CREATE TABLE audit_events (
    id TEXT NOT NULL PRIMARY KEY,
    sequence BIGINT NOT NULL UNIQUE,
    team_id TEXT,
    actor_type TEXT NOT NULL,
    actor_id TEXT,
    action TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT,
    before TEXT,
    after TEXT,
    ip TEXT,
    at BIGINT NOT NULL,
    previous_fingerprint TEXT NOT NULL,
    fingerprint TEXT NOT NULL
);
CREATE INDEX audit_events_team_id_at ON audit_events (team_id, at);

CREATE TABLE undo_steps (
    id TEXT NOT NULL PRIMARY KEY,
    audit_event_id TEXT NOT NULL UNIQUE REFERENCES audit_events (id),
    action TEXT,
    args_sealed TEXT,
    expects_sealed TEXT,
    undone_by_event_id TEXT REFERENCES audit_events (id),
    impossible_reason TEXT
);
CREATE INDEX undo_steps_undone_by_event_id ON undo_steps (undone_by_event_id);

-- What a plan changes and where that is, as it was when the plan was made. `project_id` and
-- `environment_id` also say who may see it. None of the IDs is a link, because a plan stays after
-- its item is gone, and may be about one that does not exist yet.
CREATE TABLE plans (
    id TEXT NOT NULL PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    project_id TEXT,
    project_name TEXT,
    environment_id TEXT,
    environment_name TEXT,
    target_type TEXT NOT NULL,
    target_id TEXT,
    target_name TEXT,
    scope_name TEXT,
    hidden_value BOOLEAN NOT NULL DEFAULT FALSE,
    undo_of TEXT,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    args_sealed TEXT NOT NULL,
    preview TEXT NOT NULL,
    state TEXT NOT NULL,
    decided_by TEXT,
    decided_at BIGINT,
    expires_at BIGINT NOT NULL
);
CREATE INDEX plans_team_id ON plans (team_id);

CREATE TABLE settings (
    id TEXT NOT NULL PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    value TEXT,
    value_sealed TEXT
);
