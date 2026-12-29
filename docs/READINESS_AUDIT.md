# Pre-Staging Readiness Audit — Risk-Management

**Date:** 2026-12-29 (UTC) · **Branch:** `arena/5d128b45-risk-management`
**Base:** `06e7040` (verified by `docs/ACCEPTANCE_AUDIT.md`) · **Scope:** focused
readiness review only — no new features, no UI redesign. Prior acceptance
audit (`docs/ACCEPTANCE_AUDIT.md`) was not repeated; its open items are
re-assessed in §5.

## 0. Verdict

**The codebase is staging-ready. It is not yet declared production-ready.**

All code-level findings of this audit are fixed and CI-verified (§4). What
remains before a real go-live is operator/hosting work that cannot be done
from this repository: TLS termination and secret provisioning on the target
hosts, scheduled off-host backups, rotation of legacy `cash` workflow tokens
(external repo, read-only here), and one recommended browser test with a
real synthetic iScore PDF (§5). Production readiness will be claimed only
after those items are executed and verified on the staging host.

## 1. Findings fixed in this audit

Severity = impact if left unfixed in production. "Fix" = the change shipped.

### F1 · Placeholder JWT secrets were accepted — **Medium (security)**
`config.rs` only required `JWT_SECRET` length ≥ 32. The value shipped in
`.env.example` (`CHANGE_ME_WITH_…`, 40 chars) passes that check, so a
verbatim copy would sign every session with a publicly known key — total
auth bypass for anyone who has seen the repo.
**Fix:** `validate_jwt_secret()` rejects known placeholders
(case-insensitive substring match), single-repeated-character secrets, and
short values; boot fails fast with a generation hint. Unit-tested, including
the exact `.env.example` value and the CI test secrets (which keep working).

### F2 · Duplicate report versions from double-submit — **Medium (data integrity)**
The vendored wizard submits on both "generate" and "copy", so one officer
action could create two identical immutable report versions (v1/v2), which
then read as a correction cycle in the manager UI. Accepted-audit gap (a).
**Fix:** `submit_report` is now idempotent: while the ticket is
`report_submitted`, a byte-identical resubmission (plain text + HTML +
draft JSON) returns the existing version (`"duplicate": true`) and records
an audit activity instead of inserting a phantom version. A correction
request moves the ticket out of `report_submitted`, so genuine revised
submissions still version up.
**This is the one behavior-affecting change in this audit** (workflow
semantics, not UI). It is server-side only — the vendored wizard is
untouched. Reverting it is deleting one clearly-marked block in
`src/reports.rs`. Flagged here for explicit review.

### F3 · History tables could be DELETE-erased by a privileged connection — **Medium (data integrity)**
Migration 000003 blocks UPDATE on `ticket_activities`, `ticket_schedules`,
`audit_logs` by trigger for every role (including owner), but DELETE was
only addressed by a deployment note ("run with a least-privilege role").
A connection as owner/superuser could erase the audit trail.
**Fix:** migration `20261229000004_history_delete_guard.sql` adds
role-independent BEFORE DELETE triggers on all three history tables
(same append-only error shape), plus an integration test proving the
guard fires even for the superuser test connection. A documented emergency
hatch (owner disables the trigger for a specific erasure) is in the
migration comments. No application path deletes history, so nothing breaks.

### F4 · No backup/restore procedure existed — **Medium (operability)**
`docker-compose.yml` admitted production still needed "automated
backups/PITR" but the repo shipped nothing: no script, no rehearsal, no
runbook. A first restore attempt during an incident is how data gets lost.
**Fix:** `scripts/backup.sh` (pg_dump custom format, verified with
`pg_restore --list`, retention pruning, 0600 files) and
`scripts/restore-check.sh` (restore newest dump into a scratch DB,
sanity-query, drop; refuses non-scratch names). A new CI job
**Backup + restore rehearsal** applies all migrations to a real
PostgreSQL 16, runs both scripts end-to-end (real dump → real restore →
seed-data assertion), and fails the build if the round-trip breaks.
`docs/DEPLOYMENT.md` §5 documents scheduling, off-host copies, the full
restore procedure, and RPO expectations.

### F5 · Docker image built unpinned deps and ran as root — **Medium (security/operability)**
The `Dockerfile` did not copy `Cargo.lock` (each image build could resolve
different dependency versions than the tested tree) and ran the server as
root with no healthcheck.
**Fix:** copy `Cargo.lock` + `cargo build --release --locked`; dedicated
unprivileged `app` user (`USER app`); `HEALTHCHECK` probing the app port.

### F6 · `TOKEN_TTL_HOURS` was unbounded — **Low (security)**
A typo (`7200`) would silently mint ~10-month sessions; `0`/negative gave
already-expired tokens.
**Fix:** parsed value is clamped to **1..=72** hours with a boot-time
warning naming the configured and effective values; unparsable values fall
back to 12 with a warning. Unit-tested.

### F7 · SIGTERM not handled — **Low (operability)**
Graceful shutdown listened only for Ctrl+C (SIGINT). `docker stop` /
Kubernetes send SIGTERM, so in-flight requests were dropped mid-flight.
**Fix:** shutdown now triggers on SIGINT **or** SIGTERM (unix).

### F8 · Minor config/ops gaps — **Low**
- `DATABASE_URL=""` passed validation → now rejected as empty at boot.
- Compose `db` service had no restart policy → `restart: unless-stopped`.
- `.env.example` comments updated to match enforced behavior.
- CI: new tracked-file secret-pattern scan step (private-key headers,
  common token shapes) fails the build on an obvious live secret.

## 2. Reviewed and found sound (no change needed)

- **Session/JWT design.** HS256 with pinned algorithm validation and expiry
  enforcement (`Validation::new(HS256)` + `validate_exp`). Cookie is
  `HttpOnly; SameSite=Lax`, `Secure` gated by `COOKIE_SECURE`, `Max-Age`
  matches token expiry. The browser client never stores the token
  (no `localStorage`, no `Authorization` header — verified in `api.js` /
  `login.html`); it relies solely on the HttpOnly cookie. The JSON body of
  the login response also carries the token for non-browser API clients,
  and `Authorization: Bearer …` is accepted server-side — both are inert
  for the web UI.
- **Revocation.** Every credential-changing path bumps `token_version`:
  logout, self-service password change, department-manager reset, and
  deactivation. The request extractor re-reads role, scope mode and
  `is_active` from the database on **every** request, so demotions and
  scope changes by a manager take effect immediately (not at token expiry).
  This is why no `password_changed_at` timestamp was added — `token_version`
  already covers all paths; adding a second mechanism was judged redundant.
- **Password handling.** Argon2id hashing; login uses a constant-work dummy
  hash for unknown accounts (no user-enumeration timing oracle); per
  IP+email limiter (10 failures / 15 min) with audit logging on lockout;
  empty-credential and inactive-account paths fail uniformly.
- **HTTP hardening.** Router-wide 4 MiB body limit; security headers on
  every response (`nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`, `Cache-Control: no-store` on API, CSP on
  platform pages with `/reporting/` exempt by design — see provenance docs,
  HSTS emitted when cookies are `Secure`). CORS is same-origin by default;
  the opt-in is a single exact origin with credentials — never wildcard.
  `X-Forwarded-For` is honored only with `TRUST_PROXY_HEADERS=true`.
- **Data access.** All SQL is parameterized (sqlx runtime-checked queries);
  DB errors surface as generic messages; out-of-scope tickets return a
  uniform 404; ticket transitions re-check state under row lock; report
  submission is transactional (supersede + insert + status + audit commit
  together). The pool is bounded (10 connections).
- **Secrets hygiene (verified by scan).** Pattern scan over tracked files
  and recent git history found no private keys, tokens, or cloud keys, and
  no `.env` has ever been committed. CI now enforces this per push (F8).
- **Geo integrity.** Branch creation already validates region↔governorate
  consistency in the API (400 on mismatch) — verified in `geo.rs`; no
  change needed.
- **Health/shutdown.** `GET /api/health` reports database reachability in
  the body (`ok`/`degraded` — note: always HTTP 200; monitor the body, see
  runbook §5); SIGINT graceful shutdown pre-existed (SIGTERM added, F7).

## 3. Changed files

| File | Change |
|---|---|
| `src/config.rs` | F1 placeholder/degenerate JWT-secret rejection; F6 TTL clamp 1..=72; F8 empty-`DATABASE_URL` rejection; unit tests |
| `src/main.rs` | F7 SIGTERM graceful shutdown |
| `src/reports.rs` | F2 idempotent duplicate report submission |
| `migrations/20261229000004_history_delete_guard.sql` | F3 DELETE guards on history tables |
| `tests/integration.rs` | Tests for F2 (duplicate submit) and F3 (history DELETE rejection) |
| `scripts/backup.sh`, `scripts/restore-check.sh` | F4 backup + restore rehearsal |
| `.github/workflows/ci.yml` | F4 `backup-restore` job; F8 secret-pattern scan step |
| `Dockerfile` | F5 locked build, non-root user, healthcheck |
| `docker-compose.yml` | F8 `restart: unless-stopped` on db; runbook pointer |
| `.env.example` | F1/F6 comment accuracy |
| `docs/DEPLOYMENT.md` | New production runbook (hosting, TLS, secrets, least-privilege SQL, backups, rollback) |
| `docs/READINESS_AUDIT.md` | This report |

`cash` (production repo) was not modified in any way — read-only throughout,
per standing constraints. It remains at `636845c`.

## 4. Test results

Final validating run: **52494617016** on tree `52304d1` — **all 10 CI jobs
green**: Rust formatting, Clippy (warnings denied), Build + unit tests
(including the new `config.rs` validation unit tests), PostgreSQL
integration tests (9 tests incl. the new duplicate-submit idempotency and
history-DELETE-guard tests, against real PostgreSQL 16), Browser E2E
(Playwright, 15 screens), Frontend JS syntax + secret-pattern scan,
Reporting provenance, Commit Cargo.lock, Auto-format, and the new
**Backup + restore rehearsal** (real `pg_dump` → `pg_restore` round-trip
with seed-data assertion). Follow-up commits after that run are
documentation-only.

Two defects were caught by CI during this audit and fixed before the green
run — recorded here because both are instructive:

1. A compile error (`&json!` passed where `audit::record` takes `Value` by
   value) in the new idempotency block — caught by every Rust job.
2. The restore rehearsal initially failed because the CI runner's
   postgresql-common wrapper silently selected a **PG18 client** against
   the PG16 server: PG18 dumps contain `SET transaction_timeout`, which is
   fatal to a PG16 restore preamble (nothing is restored). Fixed by
   pinning `/usr/lib/postgresql/16/bin` in `PATH` for the job, hardening
   `restore-check.sh` against benign skew errors, and documenting the
   matching-major requirement (F4 / runbook §5). Post-fix, the rehearsal
   restores all 27 seeded governorates and passes its sanity queries.

## 5. Acceptance-audit gaps — status update

From `docs/ACCEPTANCE_AUDIT.md`:

- **(a) Duplicate report versions → FIXED** (F2 above; integration-tested).
- **(b) Real synthetic iScore PDF through Chrome → still open.** The parser
  library load + extraction modal are browser-verified (Playwright E2E);
  the parse pipeline itself is proven byte-identical to the `cash` original
  via jsdom. Feeding an actual synthetic Arabic iScore PDF through Chrome
  remains a pre-launch test-data task; nothing in this audit changed that
  status. Recommended as the first staging test.
- **(c) Password-change UX → still open (approval-gated).** Backend
  `POST /api/auth/change-password` exists and is tested; managers can reset
  passwords from the Users page meanwhile. A self-service UI is a product
  change — per instructions it needs your approval before implementation.
- **(d) Arabic font fallback → still open (approval-gated).** Font stack
  falls back to the system Arabic font; bundling a webfont is a design
  change requiring approval.

## 6. Unresolved blockers and operator actions before go-live

None of these are code defects; they are deployment/ownership items. The
system should not be called production-ready until 1–3 are done and
verified on the staging host.

1. **Host provisioning** — PostgreSQL 16 + TLS reverse proxy + production
   env (`COOKIE_SECURE=true`, real `JWT_SECRET` from a secrets store,
   `TRUST_PROXY_HEADERS=true` only behind your own proxy). Procedure:
   `docs/DEPLOYMENT.md` §1–2, §6. Decide PITR/WAL archiving vs. nightly
   logical dumps for the recovery-point objective (§5).
2. **Backup schedule + off-host storage** — cron/systemd-timer the backup
   script, copy dumps off-host, run `restore-check.sh` once by hand on the
   staging host. (The restore *mechanism* is CI-proven; the schedule and
   off-host copy are yours to switch on.)
3. **Legacy `cash` tokens** — old tokens embedded in the production repo's
   GitHub Pages workflows must be rotated by the repo owner in GitHub.
   Out of scope here by constraint (`cash` is read-only for this session).
4. **Synthetic iScore PDF browser test** (§5b) — recommended before officers
   rely on extraction in production.
5. **Approval-gated UX items** (§5c, §5d, plus the 12 h no-warning expiry
   note from the acceptance audit) — implement only on your go-ahead.

Accepted risks (documented, mitigations in place): sequential ticket codes
are enumerable in principle (auth + scope checks + uniform 404 apply);
login rate limiting is per-process (single-instance deployment — see
runbook §1); `/api/health` returns HTTP 200 even when degraded (alert on
body).
