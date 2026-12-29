-- One-time Railway DEMO database bootstrap. Run ONCE as the PostgreSQL
-- superuser of the Railway-managed Postgres service BEFORE the first app
-- deploy (e.g. in the psql session opened by `railway connect postgres`).
-- Mirrors the Compose model: a migrator-owned database, a restricted
-- runtime role with default privileges on future migrator-created tables.
-- See docs/RAILWAY_DEMO.md for the interactive psql steps.
--
-- Passwords are psql variables set by the operator (\set ...) — the VALUES
-- must match the app service's RISK_MIGRATOR_PASSWORD / RISK_APP_PASSWORD
-- variables and must never be committed:
--   \set migrator_password '...'
--   \set app_password '...'
--   \i staging/railway-db-bootstrap.sql

\set ON_ERROR_STOP on

CREATE ROLE risk_migrator LOGIN PASSWORD :'migrator_password';
CREATE ROLE risk_app LOGIN PASSWORD :'app_password';
CREATE DATABASE risk_management OWNER risk_migrator;

\connect risk_management

GRANT CONNECT ON DATABASE risk_management TO risk_app;
GRANT USAGE ON SCHEMA public TO risk_app;
ALTER DEFAULT PRIVILEGES FOR ROLE risk_migrator IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE ON TABLES TO risk_app;
ALTER DEFAULT PRIVILEGES FOR ROLE risk_migrator IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO risk_app;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
