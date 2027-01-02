-- How much memory one build on a server gets, and when it is stopped. Empty means Podnest's own rule.
ALTER TABLE servers ADD COLUMN build_memory_mb BIGINT;
ALTER TABLE servers ADD COLUMN build_minutes BIGINT;
