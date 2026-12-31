CREATE TABLE visitor_counts (
    service_id TEXT NOT NULL,
    day BIGINT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    count BIGINT NOT NULL,
    PRIMARY KEY (service_id, day, kind, name)
);
CREATE INDEX visitor_counts_day ON visitor_counts (day);

CREATE TABLE visitors_seen (
    service_id TEXT NOT NULL,
    day BIGINT NOT NULL,
    visitor TEXT NOT NULL,
    PRIMARY KEY (service_id, day, visitor)
);
CREATE INDEX visitors_seen_day ON visitors_seen (day);

CREATE TABLE visitor_salts (
    day BIGINT NOT NULL PRIMARY KEY,
    salt TEXT NOT NULL
);

CREATE INDEX request_logs_service_id_id ON request_logs (service_id, id);
