-- Whether a person switched the domain off. It keeps its name, its settings and its certificate, but
-- visitors do not reach the app there.
ALTER TABLE domains ADD COLUMN is_off BOOLEAN NOT NULL DEFAULT FALSE;
