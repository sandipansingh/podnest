-- A single database inside a Compose project: its name in the Compose file. Empty for everything else.
ALTER TABLE backups ADD COLUMN part TEXT;
ALTER TABLE backup_plans ADD COLUMN part TEXT;
