#!/usr/bin/env bash
# PostgreSQL backup for Risk-Management using pg_dump (custom format).
#
# Usage:
#   DATABASE_URL=postgres://user:pass@host:5432/risk_management ./scripts/backup.sh
#   # or with discrete libpq variables: PGHOST/PGPORT/PGUSER/PGPASSWORD/PGDATABASE
#
# Environment:
#   BACKUP_DIR              directory for dumps        (default: ./backups)
#   BACKUP_RETENTION_DAYS   delete dumps older than N (default: 14; 0 = keep all)
#
# Requires: pg_dump and pg_restore with the SAME major version as the server
# (e.g. PostgreSQL 16 tools for a PG16 server). A newer client can produce
# dumps that older servers cannot restore.
# Schedule with cron/systemd timer on the database host; see docs/DEPLOYMENT.md.
set -euo pipefail

umask 077

BACKUP_DIR="${BACKUP_DIR:-./backups}"
RETENTION_DAYS="${BACKUP_RETENTION_DAYS:-14}"
mkdir -p "$BACKUP_DIR"

timestamp="$(date +%Y%m%d-%H%M%S)"
outfile="$BACKUP_DIR/risk_management-$timestamp.dump"

echo "backup: dumping to $outfile"
if [ -n "${DATABASE_URL:-}" ]; then
    pg_dump "$DATABASE_URL" -Fc -f "$outfile"
else
    pg_dump -Fc -f "$outfile"
fi

# Sanity: non-empty and readable by pg_restore.
test -s "$outfile"
pg_restore --list "$outfile" > /dev/null

if [ "$RETENTION_DAYS" -gt 0 ]; then
    find "$BACKUP_DIR" -name 'risk_management-*.dump' -type f \
        -mtime "+$RETENTION_DAYS" -print -delete
fi

echo "backup: OK $outfile ($(stat -c%s "$outfile") bytes)"
