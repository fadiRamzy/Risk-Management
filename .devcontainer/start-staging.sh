#!/usr/bin/env bash
# Start the full Risk-Management staging stack INSIDE the codespace,
# reusing the existing docker-compose.staging.yml, db-init scripts,
# hardening SQL, seed and smoke scripts exactly as on a VPS
# (see docs/STAGING_DEPLOYMENT.md §3–§4 and the CI staging job).
#
# - PostgreSQL data persists in the staging_risk_pgdata Docker volume for
#   as long as this codespace exists (stop/start included; a codespace
#   REBUILD starts fresh — just re-run this script).
# - All credentials are synthetic and generated inside the codespace in
#   .devcontainer/codespace.env (gitignored, mode 600, never printed).
# - Safe to re-run: migrations, hardening, bootstrap guard, seed and smoke
#   are all idempotent.
#
# Do NOT hand-edit .env.staging in a codespace: this script regenerates it
# from .devcontainer/codespace.env (the single source of truth). To rotate
# credentials: `docker compose ... down -v`, delete codespace.env, re-run.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

LOCAL_ENV=".devcontainer/codespace.env"
if [ ! -f "$LOCAL_ENV" ]; then
    bash .devcontainer/post-create.sh
fi
set -a
# shellcheck disable=SC1090
. "$LOCAL_ENV"
set +a

# Materialize .env.staging (already gitignored) from the template using the
# generated values. Hex strings contain no sed-special characters.
cp .env.staging.example .env.staging
sed -i.bak \
    -e "s|^POSTGRES_PASSWORD=.*|POSTGRES_PASSWORD=${POSTGRES_PASSWORD}|" \
    -e "s|^POSTGRES_APP_PASSWORD=.*|POSTGRES_APP_PASSWORD=${POSTGRES_APP_PASSWORD}|" \
    -e "s|^JWT_SECRET=.*|JWT_SECRET=${JWT_SECRET}|" \
    .env.staging
rm -f .env.staging.bak

set -a
# shellcheck disable=SC1091
. ./.env.staging
set +a

COMPOSE="docker compose -f docker-compose.staging.yml --env-file .env.staging"

# The docker-in-docker daemon may need a few seconds after codespace start.
echo "waiting for Docker daemon..."
for _ in $(seq 1 30); do
    if docker info >/dev/null 2>&1; then break; fi
    sleep 2
done
docker info >/dev/null 2>&1 || {
    echo "error: Docker daemon not reachable. Wait a moment and re-run this script," >&2
    echo "or restart the codespace (the docker-in-docker feature starts it on boot)." >&2
    exit 1
}

echo "starting PostgreSQL 16 (migrator-owned; init creates restricted risk_app)..."
$COMPOSE up -d db
for _ in $(seq 1 60); do
    if $COMPOSE exec -T db pg_isready -U risk_migrator -d risk_management >/dev/null 2>&1; then break; fi
    sleep 2
done

echo "applying migrations as migrator..."
$COMPOSE --profile migrate run --rm migrate

echo "hardening runtime-role privileges..."
$COMPOSE exec -T -e PGPASSWORD db \
    psql -h 127.0.0.1 -U risk_migrator -d risk_management \
    -v ON_ERROR_STOP=1 -f /opt/db-hardening.sql

echo "starting app as restricted risk_app (first build takes a few minutes)..."
$COMPOSE up -d app

echo "waiting for app health..."
healthy=""
for _ in $(seq 1 30); do
    if curl -fsS http://127.0.0.1:8080/api/health 2>/dev/null | grep -q '"status":"ok"'; then
        healthy=1
        break
    fi
    sleep 3
done
if [ -z "$healthy" ]; then
    echo "error: app did not become healthy. Recent logs:" >&2
    $COMPOSE logs --tail=40 app >&2 || true
    exit 1
fi
echo "app healthy"

# Bootstrap the synthetic department manager exactly once (DB persists
# across stops, so guard on existence to stay re-runnable).
exists="$($COMPOSE exec -T -e PGPASSWORD db psql -h 127.0.0.1 -U risk_migrator \
    -d risk_management -Atc \
    "SELECT count(*) FROM users WHERE email = '${STAGING_ADMIN_EMAIL}'" | tr -d '[:space:]')"
if [ "$exists" = "0" ]; then
    echo "bootstrapping synthetic department manager..."
    $COMPOSE exec -e RISK_BOOTSTRAP_PASSWORD="$STAGING_ADMIN_PASSWORD" app \
        /app/risk-management create-user \
        --email "$STAGING_ADMIN_EMAIL" --name "Staging Dept Manager" \
        --role risk_department_manager --scope-mode national
else
    echo "synthetic department manager already exists; skipping bootstrap"
fi

export STAGING_SYNTHETIC=1
export STAGING_BASE_URL=http://127.0.0.1:8080

echo "seeding synthetic data (idempotent)..."
python3 scripts/seed-staging.py

echo "running smoke test..."
bash scripts/smoke-staging.sh

cat <<'EOF'

Staging is UP. Open the VS Code "Ports" tab and open port 8080
(visibility: PRIVATE — only you, signed in to GitHub, can reach it).

When you finish testing, STOP the codespace (saves your free quota).
Your PostgreSQL data persists in this codespace; enable "Keep codespace"
in settings if you want it retained beyond 30 stopped days.
Details: .devcontainer/README.md
EOF
