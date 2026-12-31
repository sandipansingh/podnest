ALTER TABLE usage_samples ADD COLUMN cpu_total_milli BIGINT;
ALTER TABLE usage_samples ADD COLUMN memory_total_bytes BIGINT;
ALTER TABLE usage_samples ADD COLUMN disk_total_bytes BIGINT;
