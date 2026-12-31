-- A value that is read from a secret store at each deploy. `value_sealed` then holds an empty text.
-- Without a reference: losing the connection must stop a deploy, not empty the value.
ALTER TABLE env_vars ADD COLUMN connection_id TEXT;
ALTER TABLE env_vars ADD COLUMN store_path TEXT;
