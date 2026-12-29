#!/bin/sh
# Railway pre-deploy step for the Risk-Management DEMO deployment.
#
# Runs before the app container starts, in its own container from the app
# image, inside the project private network, with the service variables
# available. Mirrors the docker-compose sequence exactly:
#   1. apply migrations as the owner role (risk_migrator)  [compose: migrate]
#   2. harden runtime-role privileges                      [compose: harden]
# Then, only when DEMO_SEED=1 (first demo deploy only), seeds synthetic demo
# geography + users. The app itself always starts as risk_app with
# RM_SKIP_BOOT_MIGRATIONS=true and verifies applied migrations read-only.
#
# Required service variables (values live only in Railway, never in git):
#   MIGRATOR_DATABASE_URL, DATABASE_URL  — see docs/RAILWAY_DEMO.md
# Optional: DEMO_SEED=1                  — synthetic demo data on this deploy
set -eu

: "${MIGRATOR_DATABASE_URL:?MIGRATOR_DATABASE_URL must be set (see docs/RAILWAY_DEMO.md)}"
: "${DATABASE_URL:?DATABASE_URL must be set (see docs/RAILWAY_DEMO.md)}"

echo "[predeploy] applying migrations as risk_migrator"
DATABASE_URL="$MIGRATOR_DATABASE_URL" /app/risk-management migrate

echo "[predeploy] hardening runtime-role privileges"
psql "$MIGRATOR_DATABASE_URL" -v ON_ERROR_STOP=1 -f /app/staging/db-hardening.sql

if [ "${DEMO_SEED:-}" = "1" ]; then
    echo "[predeploy] DEMO_SEED=1: seeding synthetic DEMO geography and users"
    psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f /app/staging/railway-demo-seed.sql
    /app/scripts/railway-create-demo-users.sh
    echo "[predeploy] demo seeding finished — remove the DEMO_SEED variable afterwards"
fi

echo "[predeploy] OK"
