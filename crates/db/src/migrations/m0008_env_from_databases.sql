-- A value that is a part of a database's address, such as its password, and is read from the database
-- at each deploy. `value_sealed` then holds an empty text. Without a reference: losing the database
-- must stop a deploy, not empty the value.
ALTER TABLE env_vars ADD COLUMN database_id TEXT;
ALTER TABLE env_vars ADD COLUMN database_part TEXT;
