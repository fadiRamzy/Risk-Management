# Production readiness — Phase 3 audit, deployment preparation, and zero-cost feasibility

Status: **the application is production-prepared; it is NOT yet deployed.**
No hosting was provisioned, no account was created, and nothing was exposed
publicly during this phase. This document records (a) the production-readiness
audit, (b) the safe fixes applied, (c) deployment/bootstrap/backup/rollback
procedures, (d) the pre-deployment security checklist, and (e) an honest
zero-cost deployment feasibility evaluation. Operational mechanics remain in
`docs/DEPLOYMENT.md` (the runbook); this file is the readiness record that
points at it.

Scope guardrails observed throughout: changes only in `Risk-Management`;
the production `cash` repository was not modified; synthetic data only in
tests; no destructive migrations; no paid services, payment methods, or
external provisioning; GitHub Actions used for CI only, never as a server.

## 1. Audit findings and fixes

### Confirmed issues — fixed in this phase

| # | Finding | Evidence | Fix |
|---|---|---|---|
| 1 | `GET /api/health` always returned HTTP 200, even when the database was unreachable (`{"status":"degraded"}` with 200). Docker healthchecks and proxies therefore treated a dead-database app as healthy. | `src/tickets.rs` health handler before fix | Health now returns **503** when the database check fails, 200 only when healthy (body unchanged). The Docker `HEALTHCHECK` was also upgraded from a raw TCP probe to an HTTP `GET /api/health` so it exercises the database check (`Dockerfile`). |
| 2 | With `TRUST_PROXY_HEADERS=true`, the client IP was taken from the **first** `X-Forwarded-For` entry. Behind an append-style proxy that entry is whatever the client claimed, letting a client spoof its limiter bucket/audit IP. | `src/state.rs` `client_ip` before fix | The **last** entry is now used — the address the proxy actually observed. With an overwriting proxy (single entry) behavior is identical. Unit tests cover untrusted/single/chain/empty cases. |
| 3 | `CORS_ORIGIN` accepted any non-empty string. A value like `*`, a comma-separated list, or a path would reach the credentialed CORS layer as-is. | `src/config.rs` before fix | Boot-time validation: empty = disabled; otherwise exactly one `scheme://host[:port]`, no path. Wildcard/multi-origin values are a **boot error**, never silently used. Unit tests added. |
| 4 | PostgreSQL pool size was hard-coded (`max_connections(10)`) with no way to tune it per deployment. | `src/main.rs` `connect_pool` before fix | New `DB_MAX_CONNECTIONS` setting (default 10, clamped 1..=100) wired through the server pool and both compose files. Default behavior unchanged. |
| 5 | `docs/DEPLOYMENT.md` drift: described the login limiter as in-memory/per-process (superseded by the PostgreSQL-backed limiter), granted the runtime role INSERT/UPDATE on `_sqlx_migrations` (contradicts the hardening revokes), and claimed there is no self-service password-change UI (the change-password page exists and the change is enforced server-side). | `docs/DEPLOYMENT.md` §1, §4, §8 before fix | Documentation corrected to the implemented split-role flow and DB-backed limiter; §2 gained `DB_MAX_CONNECTIONS` and the stricter CORS/proxy guidance. |

### Verified sound (no change needed)

- **Secrets fail closed**: both compose files require `${VAR:?…}` for
  `POSTGRES_PASSWORD`, `POSTGRES_APP_PASSWORD`, and `JWT_SECRET` (no
  defaults); `.env`/backups are gitignored; the server refuses
  placeholder/degenerate `JWT_SECRET` values at boot.
- **Split database roles**: `risk_migrator` owns the schema and runs
  migrations only; `risk_app` runs the app with no DDL, no DELETE except the
  narrow `user_scopes` replacement, and no UPDATE/DELETE on append-only
  history (`ticket_activities`, `audit_logs`). Enforced by CI probes in the
  `Top-level compose smoke` job.
- **Session/cookie**: HttpOnly, `SameSite=Lax`, `Secure` iff
  `COOKIE_SECURE`; JWT with `token_version` revocation and per-request
  database reload; forced password change enforced server-side.
- **CORS**: disabled unless `CORS_ORIGIN` is set; single exact origin with
  credentials (now validated, finding #3).
- **Login throttling**: PostgreSQL-backed atomic counters, per-(IP,account)
  and per-IP 429 + `Retry-After`, per-account progressive delay only (never
  an account lockout from email submissions alone), `"unknown"` IP never
  bucketed. Covered by integration tests including restart persistence and
  20-way concurrency.
- **Bootstrap**: no default credentials anywhere; `create-user` requires an
  explicit password (`--password` or `RISK_BOOTSTRAP_PASSWORD`) and sets
  `must_change_password`, so the first login must change it.
- **Graceful shutdown**: SIGINT/SIGTERM drain connections.
- **Backups**: `scripts/backup.sh` (custom-format `pg_dump`, 0600 files,
  `pg_restore --list` sanity check, retention pruning) and
  `scripts/restore-check.sh` (scratch-database rehearsal) exist and run in
  CI (`Backup + restore rehearsal` job; PG16 client tools are pinned
  because newer clients emit settings PostgreSQL 16 rejects).

### Recommendations (not implemented — operator decisions, see §7)

1. Terminate TLS at a reverse proxy in front of the app (the binary speaks
   plain HTTP); set `COOKIE_SECURE=true`. The staging compose `tls` profile
   (Caddy) is the reference shape.
2. Keep the database port unreachable from anything except the app host;
   the bundled compose binds db/app ports to `127.0.0.1` for this reason.
3. Copy backups **off the host**; a backup on the same disk as the database
   does not survive disk loss. Schedule `scripts/backup.sh` (cron/systemd
   timer) — scheduling itself is an operator action, not shipped code.
4. Alert on `GET /api/health` returning non-200 (or `"status":"degraded"`)
   and on backup job failures. Log shipping/aggregation is out of scope for
   this codebase; `RUST_LOG` controls verbosity and logs never include
   passwords/secrets (verified in Phase 2 audit redaction work).
5. Multi-instance operation is safe for auth/throttling (shared DB state)
   but has not been CI-exercised as a topology; validate before relying on
   it, and keep total pool connections below the database
   `max_connections`.

## 2. Production deployment (summary)

Full mechanics: `docs/DEPLOYMENT.md`. Template: `.env.production.example`
(copy to `.env` on the host only; generate secrets with `openssl rand -hex
32` for each database password — they must differ — and `openssl rand -hex
64` for `JWT_SECRET`).

1. Provision the host per §6's conclusion (approved infrastructure only).
2. Install Docker + Compose (or run the binary + PostgreSQL 16 natively per
   `docs/DEPLOYMENT.md` §4).
3. Place `.env` (from `.env.production.example`) on the host; confirm every
   required secret is set — compose refuses to start otherwise.
4. `docker compose up` brings up: `db` → one-off `migrate` (owner
   credentials) → one-off `harden` (privilege revokes) → `app` with
   `RM_SKIP_BOOT_MIGRATIONS=true` (boot verifies applied migrations
   read-only and fails fast if the migrate step was skipped).
5. Put the TLS reverse proxy in front; set `COOKIE_SECURE=true` and, only if
   that proxy strips/overwrites client-supplied `X-Forwarded-For`,
   `TRUST_PROXY_HEADERS=true`.
6. Bootstrap the first administrator (§3), schedule backups (§4), run the
   §5 checklist, then smoke-test: login, forced password change, create a
   ticket, run the visit workflow.

## 3. First-admin bootstrap procedure

There are intentionally **no default credentials**. The first
department-manager account is created once, on the host, with the shipped
binary (compose: run it against the `app` service environment / migrate
network, or use the same image with `risk_app` credentials):

```bash
# Password via environment so it never lands in shell history:
export RISK_BOOTSTRAP_PASSWORD="$(openssl rand -hex 24)"   # hand to the admin securely, then unset
docker compose run --rm app ./risk-management create-user \
  --email <admin-email> \
  --name "<full name>" \
  --role risk_department_manager \
  --scope-mode national
unset RISK_BOOTSTRAP_PASSWORD
```

- The account is created with `must_change_password = TRUE`: the first
  login can do nothing except change the password (enforced server-side,
  not just in the UI). The temporary password must be delivered over a
  separate secure channel and changed immediately.
- Verify: sign in, complete the forced change, confirm the normal UI is
  reachable, and confirm `auth_password_change` appears in the audit log
  (department-manager audit view, `frontend/audit.html`).
- Create remaining users from the Users page (department managers only);
  `scripts/seed-staging.py` is synthetic-only and must never be pointed at
  production data.
- Never print, commit, or log the bootstrap password; rotate `JWT_SECRET`
  if it is ever exposed (rotation invalidates all sessions).

## 4. Backup and restore procedure

Shipped scripts (run on the host, with PostgreSQL 16 client tools):

```bash
# Nightly (schedule via cron/systemd timer):
PGHOST=127.0.0.1 PGPORT=5432 PGUSER=risk_migrator \
PGPASSWORD=… BACKUP_DIR=/var/backups/risk-management \
scripts/backup.sh            # retention: BACKUP_RETENTION_DAYS (default 14; 0 = keep all)

# After every deploy and on a schedule (scratch-DB rehearsal, refuses any
# database name other than the scratch one, drops it afterwards):
PGHOST=127.0.0.1 PGPORT=5432 PGUSER=risk_migrator PGPASSWORD=… \
scripts/restore-check.sh /var/backups/risk-management/<latest>.dump
# passes only if it prints RESTORE-CHECK-PASS and row-count gates succeed
```

- Copy each backup to separate storage/off-host location (§1 rec. 3).
- Real restore = restore the dump into the production database with
  `pg_restore` as the owner role, then restart the app; rehearse on a
  scratch target first (the script above is exactly that rehearsal).
- Evidence: CI's `Backup + restore rehearsal` job runs backup → verify →
  restore-check on every push/PR; the compose smoke jobs additionally
  verify runtime-role privileges and the bootstrap flow.

## 5. Pre-deployment security checklist

- [ ] `.env` exists only on the host, is gitignored, and every required
      secret is a fresh random value; the two database passwords differ;
      `JWT_SECRET` ≥ 32 chars (server rejects weak values at boot).
- [ ] `COOKIE_SECURE=true`; TLS terminates at the proxy with a valid cert.
- [ ] `CORS_ORIGIN` unset (same-origin proxy) or exactly one
      `scheme://host[:port]` — never `*`.
- [ ] `TRUST_PROXY_HEADERS=true` **only** if the proxy overwrites
      `X-Forwarded-For`; otherwise `false`.
- [ ] Database port reachable only from the app host; app port bound to
      loopback/private interface behind the proxy; nothing exposed
      publicly without the proxy.
- [ ] `migrate` and `harden` steps ran before `app` start; boot verified
      applied migrations (no pending-migration failure).
- [ ] Runtime-role probes pass: no DDL, no DELETE on history tables, no
      UPDATE on `ticket_activities`/`audit_logs` (CI `Top-level compose
      smoke` asserts exactly this shape).
- [ ] First department manager bootstrapped (§3) and forced password
      change verified end-to-end; no default/shared credentials exist.
- [ ] Backups scheduled, copied off-host, and `restore-check.sh` passes
      against the production target class.
- [ ] Health alerting in place: non-200 from `/api/health` (503 = database
      unreachable) pages the operator; backup failures alert too.
- [ ] `DB_MAX_CONNECTIONS` sized so instances × pool < database
      `max_connections`.
- [ ] Only synthetic data used in any staging/test environment; no real
      customer data until this checklist passes on the real target.

## 6. Zero-cost deployment feasibility

Requirement: no payment method, no paid services, no provisioning performed
in this phase. Each option is categorized honestly:

| Option | Category | Fit for this app |
|---|---|---|
| **Oracle Cloud Always Free** (Arm A1) | Free within permanent quota, **but a credit/debit card is required at signup** for identity verification (virtual/prepaid refused). Allowance was halved in June 2026 to 2 OCPU / 12 GB RAM, home-region only, capacity-contended, possible idle reclamation. | Technically ample; **excluded by the no-payment-method constraint** unless the card-for-verification rule is consciously waived by the owner. |
| **Google Cloud Always Free** (e2-micro) | Permanent quota, **billing account + card required**. 1 shared vCPU / 1 GB RAM, 30 GB disk, 1 GB egress, three US regions only. | Card-required (excluded) and RAM is marginal for PostgreSQL + app together. |
| **AWS Free Tier (new Free Plan)** | Trial-like: up to $200 credits, **expires after 6 months** or when credits run out; account then closes (90-day data retention). AWS says most new customers need no card, but may request payment verification; older guidance required one. | Not permanent; EC2/RDS draw down credits. Unsuitable as a lasting zero-cost home. |
| **Fly.io** | 7-day $1 no-card credit (machines stop after 5 min), then **$5/month with card on file — and exceeding $5 re-bills the whole month from the first cent** (no spending cap). | Potential future charges → excluded under a strict zero-cost guarantee. |
| **Railway Free** | Free within quota, **no card required**: $5/month usage credits, services sleep after 5–10 min idle, 1 vCPU / 0.5 GB RAM per service, 0.5 GB volumes. (Railway's docs table and pricing page differ on the credit amount — $1 vs $5; re-check before use.) | Best no-card *pilot* option for synthetic/demo data. Sleep-on-idle + tiny volumes make it unsuitable for real production data/availability expectations. Synthetic-demo runbook: `docs/RAILWAY_DEMO.md`. |
| **Render Free** | Free within quota (750 instance-hours/month, spin-down after 15 min idle) but the **free PostgreSQL expires 30 days after creation** (+14-day grace, then data deleted). Vendor states free instances are not for production. | Demo only; the database expiry alone disqualifies production use. |
| **Cloudflare Tunnel** | Free permanently (unlimited tunnels/bandwidth) as **ingress only**; requires a domain on Cloudflare DNS (domain registration itself may cost money unless already owned; Zero Trust onboarding asks for payment details even on free, though nothing is charged within limits). | Useful later as free TLS ingress in front of an approved host; it is not a server and solves nothing alone. |
| **Hetzner Cloud CX23** (~€5.99/mo + VAT) | **Paid** — cheapest serious VPS found; no free plan. | The realistic fallback the moment any budget is approved; currently excluded by the zero-cost constraint. |
| **GitHub Actions / Pages** | CI/hosting for static artifacts. | Explicitly **not** a persistent Rust/PostgreSQL server; CI use only. |

**Company Windows 10 laptop (no administrator privileges)?** Evaluated and
**not recommended as the production host**:

- Docker Desktop's per-user install needs no admin and uses the WSL 2
  backend, but **enabling WSL 2 the first time requires administrator
  privileges** (one-time, per-machine), and the Hyper-V backend requires
  admin throughout. Windows 10 must also still be within Microsoft
  servicing (22H2 is the last feature release; the company owns patching).
  So even the technical path likely needs an IT-approved one-time admin
  step — do not bypass company IT restrictions to obtain it.
- Portable PostgreSQL ZIP binaries genuinely run without an installer or
  admin rights, so a *local development* stack is feasible without Docker.
  That does not make the laptop a server: sleep/shutdown/reboots, network
  changes, single-user availability, and — decisively — running an
  organizational production service with real data on an employee laptop
  will almost certainly conflict with company IT/data-handling policy,
  which only the employer can waive. Verdict: acceptable at most for
  local testing with synthetic data under IT approval; not a production
  deployment path.

**Recommended zero-cost path:** there is currently **no permanent,
zero-cost option suitable for real production data** under the stated
constraints (no payment method at all). The honest interim is Railway Free
for a synthetic-data pilot only. For real users, one of these owner
decisions is required: (a) approve a card for identity verification only →
Oracle Always Free; (b) approve a minimal budget → Hetzner CX23; or
(c) employer-provided server/VM via company IT. Do not weaken security to
force-fit a free tier (e.g., no public database ports, no disabled auth).

## 7. Exact remaining steps before real users

1. **Owner/IT decision**: pick the hosting path from §6 (card-for-
   verification, minimal budget, or employer infrastructure) and the
   domain/DNS owner. Nothing in this phase provisioned any of it.
2. Provision the host; install Docker/Compose (or native Rust + PostgreSQL
   16); place `.env` from `.env.production.example` with generated secrets.
3. Bring the stack up in order (`db` → `migrate` → `harden` → `app`);
   confirm fail-fast behavior if any secret is missing.
4. Front the app with the TLS reverse proxy; set `COOKIE_SECURE=true` and
   `TRUST_PROXY_HEADERS` to match the real proxy behavior (§5).
5. Bootstrap the first department manager (§3); verify forced password
   change; create real users/scopes (no synthetic seed in production).
6. Schedule `scripts/backup.sh`, copy backups off-host, and pass
   `scripts/restore-check.sh` against the production target (§4).
7. Wire health alerting (`/api/health` non-200) and backup-failure alerts.
8. Smoke-test the real deployment: login + throttle (429 + `Retry-After`),
   ticket create/visit/report flow, audit-log visibility for department
   managers, `GET /api/health` 200 (and 503 semantics understood).
9. Work `docs/DEPLOYMENT.md` §6 first-deploy checklist and §5 of this file
   end-to-end; only then load real data/users.

Until steps 1–9 are completed and verified on the real target, the system
must be described as **production-prepared, not production-deployed**.
