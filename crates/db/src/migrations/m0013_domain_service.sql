-- The service in the Compose file that a domain leads to. Empty means that the settings of the project
-- and `port` say it, as before.
ALTER TABLE domains ADD COLUMN service TEXT;
