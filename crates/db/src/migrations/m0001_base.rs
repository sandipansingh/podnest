use sea_orm::DbBackend;

/// Every table for stages 1 to 5. The text is the same for both databases, except for two parts.
pub fn sql(backend: DbBackend) -> String {
    let tables = include_str!("m0001_base.sql");
    // Services point to a deploy and deploys to a service. SQLite can name a table that comes
    // later, but cannot add the link afterwards. With PostgreSQL it is the other way round.
    let live_deploy = "REFERENCES deploys (id) ON DELETE SET NULL";
    match backend {
        DbBackend::Sqlite => format!(
            "{}\n{AUDIT_SQLITE}",
            tables.replace("{live_deploy}", &format!(" {live_deploy}"))
        ),
        _ => format!(
            "{}\nALTER TABLE services ADD FOREIGN KEY (live_deploy_id) {live_deploy};\n{AUDIT_POSTGRES}",
            tables.replace("{live_deploy}", "")
        ),
    }
}

// Nobody can change or delete an audit record, not even Podnest itself.

const AUDIT_SQLITE: &str = "
CREATE TRIGGER audit_events_no_update BEFORE UPDATE ON audit_events
BEGIN SELECT RAISE(ABORT, 'audit records cannot be changed'); END;
CREATE TRIGGER audit_events_no_delete BEFORE DELETE ON audit_events
BEGIN SELECT RAISE(ABORT, 'audit records cannot be deleted'); END;
";

const AUDIT_POSTGRES: &str = "
CREATE FUNCTION refuse_audit_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'audit records cannot be changed or deleted'; END;
$$;
CREATE TRIGGER audit_events_no_update BEFORE UPDATE ON audit_events
FOR EACH ROW EXECUTE FUNCTION refuse_audit_change();
CREATE TRIGGER audit_events_no_delete BEFORE DELETE ON audit_events
FOR EACH ROW EXECUTE FUNCTION refuse_audit_change();
CREATE TRIGGER audit_events_no_truncate BEFORE TRUNCATE ON audit_events
FOR EACH STATEMENT EXECUTE FUNCTION refuse_audit_change();
";
