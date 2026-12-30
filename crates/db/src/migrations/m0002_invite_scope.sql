-- An invite can be for one project or environment, like a member.
ALTER TABLE invites ADD COLUMN project_id TEXT REFERENCES projects (id) ON DELETE CASCADE;
ALTER TABLE invites ADD COLUMN environment_id TEXT REFERENCES environments (id) ON DELETE CASCADE;
CREATE INDEX invites_project_id ON invites (project_id);
CREATE INDEX invites_environment_id ON invites (environment_id);
