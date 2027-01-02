-- What a run with a container of its own may use. Empty if it has none.
ALTER TABLE cron_runs ADD COLUMN memory_mb BIGINT;
ALTER TABLE cron_runs ADD COLUMN cpu_milli BIGINT;
