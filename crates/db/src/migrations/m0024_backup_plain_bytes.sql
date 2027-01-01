-- How large the archive of files was before it was made smaller. Empty if the backup holds it as it is.
ALTER TABLE backups ADD COLUMN plain_bytes BIGINT;
