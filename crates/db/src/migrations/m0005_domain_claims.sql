-- Several teams may wait for the same name. Only the one that proved it is theirs gets visitors.
-- SQLite cannot take UNIQUE away from a column, so the table is made again.
CREATE TABLE new_domains (
    id TEXT NOT NULL PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services (id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    path TEXT NOT NULL DEFAULT '/',
    port BIGINT,
    redirect_to TEXT,
    certificate_id TEXT REFERENCES certificates (id) ON DELETE SET NULL,
    headers TEXT NOT NULL DEFAULT '{}',
    access_rules TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL
);
INSERT INTO new_domains
    (id, service_id, host, path, port, redirect_to, certificate_id, headers, access_rules, status)
SELECT id, service_id, host, path, port, redirect_to, certificate_id, headers, access_rules, status
FROM domains;
DROP TABLE domains;
ALTER TABLE new_domains RENAME TO domains;
CREATE UNIQUE INDEX domains_active_host ON domains (host) WHERE status = 'active';
CREATE INDEX domains_host ON domains (host);
CREATE INDEX domains_service_id ON domains (service_id);
CREATE INDEX domains_certificate_id ON domains (certificate_id);
