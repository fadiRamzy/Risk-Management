#!/usr/bin/env bash
# Restore rehearsal: restore a backup into a scratch database, run sanity
# queries, then drop the scratch database. Refuses any non-scratch DB name.
#
# Usage:
#   ./scripts/restore-check.sh [backup-file]
#   # without an argument, the newest BACKUP_DIR/risk_management-*.dump is used
#
# Environment:
#   BACKUP_DIR        directory holding dumps   (default: ./backups)
#   RESTORE_CHECK_DB  scratch database name     (default: risk_restore_check)
#   Connection: PGHOST/PGPORT/PGUSER/PGPASSWORD, or DATABASE_URL (the database
#   component is swapped for the maintenance/scratch names automatically).
#
# Requires: pg_restore and psql with the SAME major version as the server
# (e.g. PostgreSQL 16 tools for a PG16 server). A newer client can produce
# dumps that older servers cannot restore.
set -euo pipefail

BACKUP_DIR="${BACKUP_DIR:-./backups}"
SCRATCH="${RESTORE_CHECK_DB:-risk_restore_check}"

case "$SCRATCH" in
    risk_restore_check*) ;;
    *)
        echo "error: refusing non-scratch database name: $SCRATCH" >&2
        exit 2
        ;;
esac
case "$SCRATCH" in
    *[!A-Za-z0-9_]*)
        echo "error: refusing database name with unsafe characters: $SCRATCH" >&2
        exit 2
        ;;
esac

backup_file="${1:-}"
if [ -z "$backup_file" ]; then
    backup_file="$(ls -t "$BACKUP_DIR"/risk_management-*.dump 2>/dev/null | head -n 1 || true)"
fi
if [ -z "${backup_file:-}" ] || [ ! -f "$backup_file" ]; then
    echo "error: no backup file found (looked in $BACKUP_DIR)" >&2
    exit 2
fi
echo "restore-check: source $backup_file"

# --- connection helpers ---------------------------------------------------
# Prefer discrete PG* variables; fall back to deriving URIs from DATABASE_URL
# by swapping the trailing database path component.
if [ -n "${DATABASE_URL:-}" ] && [ -z "${PGHOST:-}" ]; then
    maint_uri="$(printf '%s' "$DATABASE_URL" | sed -E 's#[^/?]+(\?.*)?$#postgres\1#')"
    scratch_uri="$(printf '%s' "$DATABASE_URL" | sed -E "s#[^/?]+(\?.*)?$#$SCRATCH\\1#")"
    psql_maint() { psql "$maint_uri" -v ON_ERROR_STOP=1 "$@"; }
    psql_scratch() { psql "$scratch_uri" -v ON_ERROR_STOP=1 "$@"; }
    restore_backup() { pg_restore --dbname="$scratch_uri" --no-owner "$backup_file"; }
else
    psql_maint() { psql -d postgres -v ON_ERROR_STOP=1 "$@"; }
    psql_scratch() { psql -d "$SCRATCH" -v ON_ERROR_STOP=1 "$@"; }
    restore_backup() { pg_restore -d "$SCRATCH" --no-owner --exit-on-error "$backup_file"; }
fi

drop_scratch() {
    psql_maint -q -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$SCRATCH'" > /dev/null 2>&1 || true
    psql_maint -q -c "DROP DATABASE IF EXISTS \"$SCRATCH\"" > /dev/null 2>&1 || true
}
trap drop_scratch EXIT

# --- rehearsal ------------------------------------------------------------
drop_scratch
psql_maint -q -c "CREATE DATABASE \"$SCRATCH\""

# Version-skew tolerance: a pg_dump/pg_restore client newer than the server
# can emit harmless errors for server-unknown SET parameters (observed:
# PG17+ dumps contain "SET transaction_timeout = 0", rejected by PG16).
# So do not use --exit-on-error; fail only on other "error:" lines, and let
# the sanity queries below be the hard gate.
restore_log="$(mktemp)"
set +e
restore_backup > "$restore_log" 2>&1
restore_rc=$?
set -e
cat "$restore_log"
real_errors="$(grep -E 'error:' "$restore_log" | grep -v 'transaction_timeout' || true)"
if [ -n "$real_errors" ]; then
    echo "error: pg_restore reported errors (rc=$restore_rc):" >&2
    printf '%s\n' "$real_errors" >&2
    rm -f "$restore_log"
    exit 1
fi
rm -f "$restore_log"

counts="$(psql_scratch -At -c "
SELECT 'users='        || count(*) FROM users
UNION ALL SELECT 'tickets='     || count(*) FROM tickets
UNION ALL SELECT 'governorates='|| count(*) FROM governorates
UNION ALL SELECT 'audit_logs='  || count(*) FROM audit_logs")"
echo "$counts"

gov_count="$(printf '%s\n' "$counts" | sed -n 's/^governorates=//p')"
if [ -z "$gov_count" ] || [ "$gov_count" -lt 1 ]; then
    echo "error: restored database has no governorates (seed data missing)" >&2
    exit 1
fi

echo "RESTORE-CHECK-PASS scratch=$SCRATCH governorates=$gov_count"
