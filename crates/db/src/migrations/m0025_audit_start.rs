use sea_orm::DbBackend;

/// Old audit records may go, but only from the start of the chain and only as far as `audit_start`
/// says. `podnest_actions::first_broken_record` proves that an audit record says the same.
pub fn sql(backend: DbBackend) -> String {
    let table = "
CREATE TABLE audit_start (
    id TEXT NOT NULL PRIMARY KEY CHECK (id = 'start'),
    sequence BIGINT NOT NULL,
    fingerprint TEXT NOT NULL
);";
    let trigger = match backend {
        DbBackend::Sqlite => {
            "
DROP TRIGGER audit_events_no_delete;
CREATE TRIGGER audit_events_no_delete BEFORE DELETE ON audit_events
WHEN OLD.sequence > COALESCE((SELECT sequence FROM audit_start), 0)
BEGIN SELECT RAISE(ABORT, 'audit records cannot be deleted'); END;"
        }
        _ => {
            "
CREATE FUNCTION refuse_audit_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.sequence > COALESCE((SELECT sequence FROM audit_start), 0) THEN
        RAISE EXCEPTION 'audit records cannot be changed or deleted';
    END IF;
    RETURN OLD;
END;
$$;
DROP TRIGGER audit_events_no_delete ON audit_events;
CREATE TRIGGER audit_events_no_delete BEFORE DELETE ON audit_events
FOR EACH ROW EXECUTE FUNCTION refuse_audit_delete();"
        }
    };
    format!("{table}{trigger}")
}
