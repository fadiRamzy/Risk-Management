# Risk Management System

Centralized risk-management platform for all Egyptian governorates, regions and branches:
one Rust backend, one PostgreSQL database, unified email+password login with role- and
geography-based authorization enforced on the server. The existing `cash` field-visit
reporting system (8-step wizard + iScore parser) is integrated as a preserved module —
see [`docs/ARCHITECTURE_AND_INTEGRATION_PLAN.md`](docs/ARCHITECTURE_AND_INTEGRATION_PLAN.md)
and [`docs/REPORTING_PROVENANCE.md`](docs/REPORTING_PROVENANCE.md).

No e-mail integration. No Telegram bot/API — reports are still copied and sent manually
to the existing Telegram group; the platform records the final evaluation/decision.

## Quick start (development)

Prerequisites: Rust stable (`cargo`), PostgreSQL 16 (or Docker).

```bash
cp .env.example .env        # fill POSTGRES_PASSWORD, POSTGRES_APP_PASSWORD, JWT_SECRET (openssl rand -hex 32/64)
docker compose up -d --build  # PostgreSQL + migrations + app on http://127.0.0.1:8080 (all secrets required; no defaults)
docker compose exec app /app/risk-management create-user --email boss@cash-eg.org --name "Risk Department Manager" \
  --role risk_department_manager --scope-mode national --password 'CHANGE_ME'
```

The first login with that bootstrap password must change it (enforced server-side).
The database is owned by the migrator role `risk_migrator` (migrations only); the app
connects as the restricted runtime role `risk_app` — see the header of
`docker-compose.yml`. Upgrading an older checkout's data volume: recreate it with
`docker compose down -v` (data loss) or provision roles per `docs/DEPLOYMENT.md` §4.

Host development alternative: `docker compose up -d db && docker compose run --rm migrate`,
then run `cargo run` with the restricted URL from `.env.example`
(`DATABASE_URL=postgres://risk_app:<POSTGRES_APP_PASSWORD>@127.0.0.1:5432/risk_management`
and `RM_SKIP_BOOT_MIGRATIONS=true`).

Then sign in at `http://localhost:8080/login.html`, create regions/branches under
**الهيكل الجغرافي**, create officer accounts under **المستخدمون**, and create visit
tickets under **إنشاء تذكرة**. Officers open the original reporting wizard from a ticket:
`/reporting/?ticket=RM-YYYY-######`.

Account scopes for managers: `--scope-mode national`, or repeat
`--governorate-id <uuid>` / `--branch-id <uuid>` with `--scope-mode scoped`
(also manageable later from the Users page by the Department Manager).

## Tests

```bash
cargo test --lib --bins            # unit tests (no database needed)

TEST_DATABASE_URL=postgres://postgres:postgres@localhost:5432/risk_test \
  cargo test --test integration    # full HTTP + PostgreSQL suite (disposable DB;
                                   # migrations are applied automatically)
```

GitHub Actions (`.github/workflows/ci.yml`) runs on every push/PR: rustfmt check,
clippy with warnings denied, unit tests, the PostgreSQL integration suite against a
service database, frontend JavaScript syntax checks
(`python3 scripts/check-frontend-syntax.py`), and reporting provenance verification
(`python3 scripts/verify-provenance.py` against a read-only clone of the pinned `cash`
commit). `Cargo.lock` is committed.

## Production notes

- Put the app behind HTTPS; set `COOKIE_SECURE=true` and a long random `JWT_SECRET`.
- `X-Forwarded-For` is trusted only when `TRUST_PROXY_HEADERS=true` (default off) — enable
  it solely behind a proxy that strips/sets the header, or login rate-limiting keys on
  `unknown`.
- Back up PostgreSQL (e.g. `pg_dump` + WAL/PITR) and restrict DB network access.
- Rate-limit `/api/auth/login` at the reverse proxy (in-process limiter included as a first line).
- Never commit `.env`, real customer data, passwords, or tokens to Git.

## Layout

- `src/` — Rust backend (axum + sqlx): auth, users, geography, tickets, reports.
- `migrations/` — PostgreSQL schema (Egypt's 27 governorates seeded as reference data).
- `frontend/` — platform pages (RTL, white/blue). `frontend/reporting/` is the vendored
  `cash` reporting module + `risk-bridge.js` integration layer; do not edit its logic.
- `docs/` — architecture/integration plan, reporting provenance manifest + diff.
