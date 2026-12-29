#!/bin/sh
# Runs ONCE during first database initialization (docker-entrypoint-initdb.d)
# as the bootstrap superuser. Creates the restricted runtime role (risk_app)
# and default privileges so that tables/sequences created LATER by the
# migrator role (during the `migrate` step) automatically grant risk_app
# DML rights — SELECT/INSERT/UPDATE on tables, never DELETE/TRUNCATE/DDL.
set -eu

psql -v ON_ERROR_STOP=1 \
    --username "$POSTGRES_USER" \
    --dbname "$POSTGRES_DB" \
    -v app_password="$POSTGRES_APP_PASSWORD" \
    -v dbname="$POSTGRES_DB" <<'SQL'
CREATE ROLE risk_app LOGIN PASSWORD :'app_password';
GRANT CONNECT ON DATABASE :"dbname" TO risk_app;
GRANT USAGE ON SCHEMA public TO risk_app;
ALTER DEFAULT PRIVILEGES FOR ROLE risk_migrator IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE ON TABLES TO risk_app;
ALTER DEFAULT PRIVILEGES FOR ROLE risk_migrator IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO risk_app;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
SQL
