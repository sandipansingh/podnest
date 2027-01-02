-- The other apps that answer at a path of the domain, such as `/api`. A list as JSON, because nobody
-- looks for one by itself, and because the domain stays the only owner of its name.
ALTER TABLE domains ADD COLUMN parts TEXT NOT NULL DEFAULT '[]';
