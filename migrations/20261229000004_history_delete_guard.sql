-- Audit-trail integrity (part 2): history tables reject DELETE for every role.
-- Migration 000003 already blocks UPDATE via trigger (which applies to the
-- table owner as well). This migration adds the matching DELETE guard so the
-- append-only history cannot be erased by any connection, including one made
-- as the table owner. The application never deletes tickets or history rows,
-- so no application path is affected.
-- Emergency hatch (table owner only, e.g. for a GDPR-style erasure):
--   ALTER TABLE audit_logs DISABLE TRIGGER trg_audit_logs_no_delete;
--   ... run the specific DELETE ...
--   ALTER TABLE audit_logs ENABLE TRIGGER trg_audit_logs_no_delete;

CREATE OR REPLACE FUNCTION forbid_history_delete() RETURNS TRIGGER AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: row % cannot be deleted', TG_TABLE_NAME, OLD.id;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_ticket_activities_no_delete
BEFORE DELETE ON ticket_activities
FOR EACH ROW EXECUTE FUNCTION forbid_history_delete();

CREATE TRIGGER trg_ticket_schedules_no_delete
BEFORE DELETE ON ticket_schedules
FOR EACH ROW EXECUTE FUNCTION forbid_history_delete();

CREATE TRIGGER trg_audit_logs_no_delete
BEFORE DELETE ON audit_logs
FOR EACH ROW EXECUTE FUNCTION forbid_history_delete();
