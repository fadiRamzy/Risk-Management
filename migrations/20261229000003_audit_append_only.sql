-- Audit-trail integrity: history tables are append-only at the database level.
-- UPDATEs are blocked for every role (including the table owner); the API never
-- updates these rows. DELETE protection is deployment-level: run the app with a
-- least-privilege role and REVOKE DELETE on these tables (see README/docs).
-- Note: ticket cascade deletes still work (DELETE is not blocked here) because
-- tickets themselves are never deleted by the API.

CREATE OR REPLACE FUNCTION forbid_history_update() RETURNS TRIGGER AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: row % cannot be updated', TG_TABLE_NAME, NEW.id;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_ticket_activities_no_update
BEFORE UPDATE ON ticket_activities
FOR EACH ROW EXECUTE FUNCTION forbid_history_update();

CREATE TRIGGER trg_ticket_schedules_no_update
BEFORE UPDATE ON ticket_schedules
FOR EACH ROW EXECUTE FUNCTION forbid_history_update();

CREATE TRIGGER trg_audit_logs_no_update
BEFORE UPDATE ON audit_logs
FOR EACH ROW EXECUTE FUNCTION forbid_history_update();
