# Deployment runbook — Risk-Management

Production deployment guide for the Risk-Management platform (single Rust
binary + PostgreSQL 16). Read `docs/READINESS_AUDIT.md` for the pre-staging
audit findings this runbook implements, and `docs/PRODUCTION_READINESS.md`
for the Phase 3 production-readiness audit, bootstrap/backup procedures,
pre-deployment security checklist, and zero-cost feasibility evaluation.

## 1. Topology and hosting requirements

- **App**: one stateless binary (`risk-management`, axum) serving the JSON API
  and the static frontend from a single process. Tiny footprint: 1 vCPU /
  512 MB RAM is ample for the expected team-console load; scale memory with
  concurrent report submissions (each request buffers one report, ≤4 MiB).
- **Database**: PostgreSQL **16** (the app targets PG16; older servers are not
  tested). Size disk for the dataset plus backups; put the data volume and
  the backup directory on **separate** storage so a single disk failure cannot
  take both.
- **TLS termination**: the binary speaks plain HTTP. Terminate TLS at a reverse
  proxy (nginx, Caddy, cloud LB) in front of it, and set `COOKIE_SECURE=true`.
  The app then also emits HSTS (`Strict-Transport-Security`).
- **Network**: the database port must be reachable only from the app host
  (security group / firewall / private network). Never expose PostgreSQL to
  the internet. The bundled `docker-compose.yml` binds it to `127.0.0.1` for
  exactly this reason.
- **Single instance (operational recommendation)**: the login rate limiter
  is PostgreSQL-backed (shared `login_attempts` counters) and session
  revocation uses the database `token_version`, so both are consistent
  across processes. Running more than one app instance behind the proxy is
  therefore safe for auth/throttling, but multi-instance operation has not
  been exercised as part of CI — if you scale out, keep total pool
  connections across instances below the database `max_connections`
  (`DB_MAX_CONNECTIONS`, §2) and smoke-test login, throttling, and the
  ticket flow after the change.

## 2. Configuration

Secrets come from the environment (or a gitignored `.env` used by `dotenvy`).
Copy `.env.example` as a starting point; **never commit a real `.env`**.

| Variable | Required | Default | Production guidance |
|---|---|---|---|
| `DATABASE_URL` | yes | — | `postgres://…@dbhost:5432/risk_management`. Must be non-empty. |
| `JWT_SECRET` | yes | — | ≥32 chars. The server **refuses to boot** with placeholder/deenerate values. Generate: `openssl rand -hex 64`. |
| `BIND_ADDR` | no | `0.0.0.0:8080` | Keep behind the TLS proxy; bind a private interface if the proxy is local. |
| `FRONTEND_DIR` | no | `./frontend` | In Docker: `/app/frontend` (set by the image). |
| `COOKIE_SECURE` | no | `false` | **`true` in production** (HTTPS only). Server warns loudly at boot when false. |
| `TOKEN_TTL_HOURS` | no | `12` | Clamped to **1..=72** by the server. |
| `CORS_ORIGIN` | no | unset | Leave unset when the proxy serves frontend+API from one origin (recommended). Single exact origin only (`scheme://host[:port]`); `*`, multiple origins, or a path are **boot errors**. |
| `TRUST_PROXY_HEADERS` | no | `false` | `true` **only** behind your own proxy that strips/overwrites client-supplied `X-Forwarded-For` (the server reads the last entry, which the proxy observed). Enables real IPs for the login limiter and audit trail. |
| `DB_MAX_CONNECTIONS` | no | `10` | PostgreSQL pool ceiling for the long-running server; clamped **1..=100**. Keep (instances × this value) below the database's `max_connections`. |
| `LOGIN_WINDOW_SECS` | no | `900` | Fixed window (seconds) for login/password-change failure counters; clamped **60..=86400**. Counters live in PostgreSQL (`login_attempts`), so throttling survives restarts and scales across instances. |
| `LOGIN_ACCOUNT_IP_MAX_FAILURES` | no | `10` | Failed logins per (IP, account) per window before `429` + `Retry-After`. Per-pair only — never locks the account for other IPs. Clamped **1..=1000**. |
| `LOGIN_IP_MAX_FAILURES` | no | `50` | Failed logins per IP (all accounts) per window before `429` + `Retry-After`. Clamped **1..=100000**. |
| `LOGIN_DELAY_AFTER_FAILURES` | no | `5` | Account-wide failures before logins gain a progressive delay (250ms doubling, capped). Delay only — submitting an email alone can never lock that account, and an unknown/shared IP is never used as a bucket. Clamped **0..=1000**. |
| `LOGIN_DELAY_MAX_MS` | no | `3000` | Cap for the progressive login delay (ms). Clamped **0..=60000**. |
| `PASSWORD_CHANGE_MAX_FAILURES` | no | `5` | Failed current-password attempts per user per window before `429` + `Retry-After`; attempts are audited (`auth_password_change_failed`). Successful changes and admin resets clear the counter. Clamped **1..=1000**. |
| `RUST_LOG` | no | `info` | `warning`/`error` in production if logs are noisy. |

## 3. Secrets

- **JWT_SECRET rotation**: setting a new secret invalidates every outstanding
  session immediately (users simply log in again). Rotate on suspicion of
  leakage or staff departure for operators with host access.
- **Database password**: rotate via `ALTER USER … PASSWORD` on the server and
  update `DATABASE_URL` in the app environment; restart the app.
- Store both in a secrets manager / host environment — not in the repository.
  CI includes a tracked-file secret scan; keep it that way.
- The legacy `cash` GitHub Pages workflows contain old tokens. They are
  outside this repository and must be rotated in GitHub by the repository
  owner (tracked in `docs/READINESS_AUDIT.md`, not fixed here).

## 4. Database privileges (least privilege)

Two roles are recommended:

- a **migrator** role that owns the schema (used only for deploys), and
- an **app** role used by the running binary with DML only — **no DELETE
  anywhere** (the API never deletes), and **no UPDATE on the history tables**.

History immutability is enforced in depth: triggers from migrations 000003
(block UPDATE) and 000004 (block DELETE) fire for *every* role including the
owner, so history rows cannot be edited or erased through SQL at all (short
of the owner deliberately disabling a trigger; see the migration comments).

Deploy procedure with split roles: apply migrations with the migrator
credentials via the dedicated subcommand (`risk-management migrate`, which
needs only `DATABASE_URL`) so sqlx records them in `_sqlx_migrations`, run
the hardening revokes below (history UPDATE; `_sqlx_migrations` writes),
then start the app normally with the app role and
`RM_SKIP_BOOT_MIGRATIONS=true` (boot then verifies applied state read-only
and fails fast if a migration is pending, instead of needing schema-CREATE
privilege for sqlx's `_sqlx_migrations` housekeeping). The staging compose stack
(`docker-compose.staging.yml`, `staging/db-init/`, `staging/db-hardening.sql`)
implements exactly this flow and is exercised end-to-end by CI.

```sql
-- As the database owner/migrator, after the first migrator-run boot:
CREATE ROLE risk_app LOGIN PASSWORD '…strong…';
GRANT CONNECT ON DATABASE risk_management TO risk_app;
GRANT USAGE ON SCHEMA public TO risk_app;

-- Operational tables: read/write without delete. (login_attempts is the
-- shared throttling counter table; the app inserts/updates it but never
-- deletes from it.)
GRANT SELECT, INSERT, UPDATE ON
  governorates, regions, branches, users, user_scopes, tickets, reports,
  login_attempts
  TO risk_app;

-- Append-only history: insert + read, never update/delete.
GRANT SELECT, INSERT ON ticket_activities, ticket_schedules, audit_logs
  TO risk_app;

-- sqlx bookkeeping + ticket code sequence. The runtime role only READS
-- _sqlx_migrations at boot (RM_SKIP_BOOT_MIGRATIONS verification); the
-- migrator step performs all writes — see staging/db-hardening.sql.
GRANT SELECT ON _sqlx_migrations TO risk_app;
GRANT USAGE, SELECT ON SEQUENCE ticket_code_seq TO risk_app;

-- Explicit belt-and-braces (these are grants the app role must NOT have):
REVOKE DELETE, TRUNCATE ON ALL TABLES IN SCHEMA public FROM risk_app;

-- Single exception: replacing a user's scopes deletes the old user_scopes
-- rows inside the same transaction (update_user). No other DELETE is granted.
GRANT DELETE ON user_scopes TO risk_app;
```

Note: if `risk_app` cannot run a *pending* migration at boot, startup fails
fast — that is intentional; deploy migrations with the migrator role first.

## 5. Backups and restore

Logical backups via the shipped scripts (custom-format `pg_dump`):

```bash
# Nightly (cron/systemd timer on the DB host), off-host copy afterwards:
DATABASE_URL=postgres://risk_app:…@localhost:5432/risk_management \
  BACKUP_DIR=/var/backups/risk-management \
  BACKUP_RETENTION_DAYS=14 \
  /opt/risk-management/scripts/backup.sh
```

- Dumps land in `BACKUP_DIR` as `risk_management-YYYYMMDD-HHMMSS.dump`
  (mode 0600), are verified with `pg_restore --list`, and older dumps are
  pruned by retention.
- The `pg_dump`/`pg_restore` client tools must match the server's **major**
  version (PG16 tools for a PG16 server). A newer client can emit dumps an
  older server cannot restore (observed in CI: PG18-client dumps contain
  `SET transaction_timeout`, which is fatal to a PG16 restore preamble).
  On Debian/Ubuntu, call `/usr/lib/postgresql/16/bin/pg_dump` directly or
  put that directory first in `PATH` to bypass the postgresql-common
  wrapper's newest-version selection.
- **Copy dumps off the host** (object storage / another machine). A backup on
  the same disk as the database does not protect against disk loss.
- **Rehearse restores**: `scripts/restore-check.sh` restores the newest dump
  into a scratch database, sanity-checks row counts, and drops the scratch
  database. It refuses non-scratch names. Run it after every backup change and
  at least monthly. CI (`Backup + restore rehearsal` job) executes exactly
  this flow against a fresh PostgreSQL 16 on every push.

Full restore procedure:

1. Stop the app (writes stop; in-flight requests drain via graceful shutdown
   on SIGINT/SIGTERM).
2. `dropdb`/`createdb` the target database (as migrator), or point the app at
   a freshly restored database.
3. `pg_restore --dbname="$DATABASE_URL" --clean --if-exists <dump>` (omit
   `--clean` for an empty target).
4. Start the app; migrations recorded in the dump match the binary — do not
   roll the binary *forward* across a restore without checking migration
   compatibility (see §7).
5. Verify: `GET /api/health` returns `{"status":"ok"}`, log in, open a known
   ticket.

Recovery point objective with nightly dumps: up to 24 h of data. For a
tighter RPO use WAL archiving/PITR at the hosting level (outside this repo)
and keep the logical dumps as the portable baseline.

`/api/health` always returns HTTP 200 with a JSON body — alert on
`"status":"degraded"`, not on the HTTP code.

## 6. First deployment checklist

1. Provision PostgreSQL 16; create migrator role + `risk_management` DB.
2. Create the least-privilege app role — see §4.
3. Generate `JWT_SECRET` (`openssl rand -hex 64`); store it in the host env.
4. Run the binary once with migrator credentials (applies migrations + seeds
   governorates), stop it, then start it with the app role and production env.
5. Bootstrap the first department manager:
   `risk-management create-user --email … --name … --role risk_department_manager --scope-mode national`
   (password via `--password` or `RISK_BOOTSTRAP_PASSWORD`). The first
   login with it must change the password before any other functionality
   is available — enforced server-side, not just in the UI.
6. Put the TLS reverse proxy in front; set `COOKIE_SECURE=true` and
   `TRUST_PROXY_HEADERS=true` (proxy must overwrite `X-Forwarded-For`).
7. Schedule `scripts/backup.sh`; run `scripts/restore-check.sh` once manually.
8. Smoke-test: login, create a ticket, run the visit workflow, submit a
   report from `/reporting/`, confirm it appears on the ticket page.

## 7. Upgrades and rollback

- Migrations run automatically at boot (or, with split roles +
  `RM_SKIP_BOOT_MIGRATIONS=true`, via the migrator step — see §4) and are
  **forward-only**. Before every
  deploy: take a fresh backup (§5) — that backup is your rollback handle.
- Rollback = deploy the previous binary **and** restore the pre-deploy backup
  if the new binary applied new migrations. Restoring a dump taken *after*
  new migrations into an *older* binary is not supported.
- Graceful shutdown: the binary drains connections on SIGINT/SIGTERM, so
  rolling restarts and `docker stop` do not drop in-flight submissions
  (single requests are transactional server-side; the wizard also keeps a
  localStorage draft).

## 8. Known limitations (accepted, tracked in docs/READINESS_AUDIT.md)

- Password change is available to users themselves (forced change at first
  login and voluntary change via the change-password page, both enforced
  server-side). Department managers can also reset a user's password from
  the Users page (which revokes the target user's sessions via
  `token_version` and clears their throttle counters).
- Login rate limiting is PostgreSQL-backed and shared across processes
  (`login_attempts`); per-IP hard limits only apply when a trustworthy
  client IP is available (trusted proxy configured), otherwise only
  per-account progressive delays apply — see §2 `TRUST_PROXY_HEADERS`.
- Ticket codes are sequential (`RM-YYYY-######`); they are enumerable in
  principle but every ticket read requires authentication and in-scope
  authorization (out-of-scope tickets return a uniform 404).
- Sessions last `TOKEN_TTL_HOURS` (default 12 h) with no expiry warning
  prompt in the UI.
