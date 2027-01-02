-- The server that this one is reached through, for one in a network of its own.
ALTER TABLE servers ADD COLUMN via_id TEXT;
