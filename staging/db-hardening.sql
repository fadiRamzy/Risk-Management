-- Post-migration privilege hardening for the restricted runtime role.
-- Run as the migration owner (risk_migrator) AFTER the `migrate` step has
-- applied schema changes and BEFORE starting the app as risk_app:
--
--   docker compose -f docker-compose.staging.yml --env-file .env.staging exec -T db \
--     psql -U risk_migrator -d risk_management -v ON_ERROR_STOP=1 -f /opt/db-hardening.sql
--
-- The append-only history tables are additionally protected for EVERY role
-- by triggers (migrations 000003/000004); these revokes are the
-- least-privilege second layer for the runtime role. Idempotent: safe to
-- re-run after every migration.

-- History tables: read + append only (no UPDATE; DELETE was never granted
-- via default privileges and is revoked again here for completeness).
REVOKE UPDATE ON ticket_activities, ticket_schedules, audit_logs FROM risk_app;
REVOKE DELETE, TRUNCATE ON ALL TABLES IN SCHEMA public FROM risk_app;

-- Single exception: replacing a user's scopes deletes the old user_scopes
-- rows inside the same transaction (update_user in src/users.rs). No other
-- DELETE is granted; audit/history protections above are unaffected.
GRANT DELETE ON user_scopes TO risk_app;

-- sqlx bookkeeping: the runtime role may read applied-migration state at
-- boot (to detect pending migrations) but must not modify it; schema
-- changes are applied only by the migrator (`migrate` step).
REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON _sqlx_migrations FROM risk_app;
GRANT SELECT ON _sqlx_migrations TO risk_app;
