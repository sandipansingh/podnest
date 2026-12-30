CREATE TABLE usage_samples (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT,
    server_id TEXT,
    at BIGINT NOT NULL,
    cpu_milli BIGINT NOT NULL,
    memory_bytes BIGINT NOT NULL,
    disk_bytes BIGINT NOT NULL,
    net_in BIGINT NOT NULL,
    net_out BIGINT NOT NULL
);
CREATE INDEX usage_samples_service_id_at ON usage_samples (service_id, at);
CREATE INDEX usage_samples_server_id_at ON usage_samples (server_id, at);
CREATE INDEX usage_samples_at ON usage_samples (at);

CREATE TABLE request_logs (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL,
    deploy_id TEXT,
    at BIGINT NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    status BIGINT NOT NULL,
    duration_ms BIGINT NOT NULL,
    bytes BIGINT NOT NULL,
    country TEXT
);
CREATE INDEX request_logs_service_id_at ON request_logs (service_id, at);
CREATE INDEX request_logs_at ON request_logs (at);

CREATE TABLE uptime_checks (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL,
    at BIGINT NOT NULL,
    ok BOOLEAN NOT NULL,
    duration_ms BIGINT NOT NULL
);
CREATE INDEX uptime_checks_service_id_at ON uptime_checks (service_id, at);
CREATE INDEX uptime_checks_at ON uptime_checks (at);
