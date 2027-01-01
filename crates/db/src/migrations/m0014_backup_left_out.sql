-- What the database's server held that is not in the backup, as a JSON list of texts. Empty if nobody
-- asked.
ALTER TABLE backups ADD COLUMN left_out TEXT;
