# Staging deployment guide — Risk-Management

**Status: PREPARED — not yet deployed (2026-12-29).** Everything in the
repository is ready to deploy; the remaining steps need your hosting account,
a small spend approval (~€6/month), and ~20 minutes of commands on the host.
This guide assumes: staging only, synthetic test data only, no production
data, no production database. The production system `cash` is untouched.

## 0. What is already done

- Repository audited: working tree clean, everything pushed to
  `arena/5d128b45-risk-management` (HEAD `975d9d6` + staging artifacts).
- Pre-staging readiness audit complete (`docs/READINESS_AUDIT.md`): all
  code-level findings fixed.
- GitHub Actions CI configured (`.github/workflows/ci.yml`, triggers on
  `push` + `pull_request`): 10 jobs — format, clippy, unit tests,
  PostgreSQL 16 integration (9 tests), Playwright browser E2E (15 screens:
  login, roles/scopes, ticket lifecycle, reporting wizard, iScore lazy-load),
  frontend syntax + secret scan, reporting provenance, lockfile, auto-format,
  backup/restore rehearsal. All green on the latest runs.
- Pull request prepared for your review (**not merged** — merge only on your
  approval): https://github.com/fadiRamzy/Risk-Management/pull/1
  (`arena/5d128b45-risk-management` → `main`). Until merged, deploy staging
  from the arena branch (or a tag cut from it).
- Deployment artifacts in-repo: `Dockerfile` (locked build, non-root),
  `docker-compose.staging.yml` (app + PostgreSQL 16 + optional Caddy TLS),
  `.env.staging.example`, `scripts/seed-staging.py` (synthetic data),
  `scripts/smoke-staging.sh` (post-deploy verification), backup/restore
  scripts + runbook (`docs/DEPLOYMENT.md`).

## 1. Hosting options and indicative costs

The app is a single small binary + PostgreSQL 16; they fit comfortably on one
2 vCPU / 4 GB VPS. Prices below are **indicative — confirm at signup**;
Hetzner figures are from published late-2026 price lists.

| Option | What you get | Indicative cost | Notes |
|---|---|---|---|
| **Hetzner Cloud CX23 (recommended)** | 2 vCPU, 4 GB RAM, 40 GB NVMe, EU (Nuremberg/Helsinki) | **€5.99/mo excl. VAT** [1](https://vpsfor.dev/posts/hetzner-cx22-pricing-2026/) (older CX22 was €4.49/mo [2](https://cloudtally.eu/hetzner-cloud-prices) but is no longer orderable) | Cheapest serious option; runs the compose stack in this repo exactly as documented. |
| DigitalOcean Basic droplet | 1–2 vCPU, 1–2 GB RAM | ~$6–12/mo | Simple UI, snapshots; 1 GB is tight with PG + app + Docker overhead — pick 2 GB. |
| Fly.io | Managed app + Postgres | ~$10–25/mo combined (indicative) | Least ops, but needs adaptation (fly.toml, volume for PG, secrets via flyctl) and costs more; free allowances are minimal now. |
| Neon (DB only) + any VPS | Serverless Postgres 16 free tier | $0 for DB | Possible, but adds cross-network latency and a second account; unnecessary complexity for staging. |
| Domain name (optional) | e.g. `staging.yourdomain.com` | ~$10–15/year | Or use the free `nip.io` trick in §3 — no purchase needed for a demo URL. |

**Recommendation:** one Hetzner CX23 (~€6/mo + VAT) running
`docker-compose.staging.yml`. Total staging spend: ≈ €6–7/month, $0 domain
if you use `nip.io`.

## 2. Prerequisites (your manual steps)

1. Create the hosting account and a VPS (Ubuntu 24.04 image recommended).
2. (Optional, for a permanent URL) point a DNS **A record** for your staging
   hostname at the VPS public IP — or skip and use `nip.io` (§3).
3. Approve the spend (nothing has been purchased by the agent).

## 3. Deploy (single VPS, ~10 minutes)

SSH into the VPS, then:

```bash
# 1. Install Docker (official convenience script) and add your user to the group
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker "$USER"   # then log out/in

# 2. Fetch the code (public repo) and enter the staging directory
git clone https://github.com/fadiRamzy/Risk-Management.git /opt/risk-staging
cd /opt/risk-staging
git checkout arena/5d128b45-risk-management   # until the PR to main is merged

# 3. Configure secrets (generated locally on the host, never committed)
cp .env.staging.example .env.staging
# fill POSTGRES_PASSWORD and JWT_SECRET with fresh values:
openssl rand -hex 32   # paste into POSTGRES_PASSWORD=
openssl rand -hex 64   # paste into JWT_SECRET=
# (the server refuses to boot with the CHANGE_ME placeholders)

# 4. Build and start (app on 127.0.0.1:8080, DB on 127.0.0.1:5433)
docker compose -f docker-compose.staging.yml --env-file .env.staging up -d --build
docker compose -f docker-compose.staging.yml ps        # db should become healthy, then app up

# 5. Bootstrap the first department manager (synthetic staging account)
docker compose -f docker-compose.staging.yml exec \
  -e RISK_BOOTSTRAP_PASSWORD='staging-admin-123' app \
  /app/risk-management create-user \
  --email dept-staging@rm.local --name "Staging Dept Manager" \
  --role risk_department_manager --scope-mode national
```

### 3a. Quickest look (no domain, no TLS)

The app binds `127.0.0.1:8080`. Reach it via an SSH tunnel from your machine:

```bash
ssh -L 8080:127.0.0.1:8080 <user>@<vps-ip>
# then open http://127.0.0.1:8080/login.html
```

For local testing set `COOKIE_SECURE=false` in `.env.staging` (plain HTTP);
switch it back to `true` before using the TLS profile.

### 3b. HTTPS with a real URL (Caddy profile)

```bash
# set STAGING_DOMAIN in .env.staging to the DNS name pointing at this VPS
# (or a free demo name: staging.<VPS-IP>.nip.io — resolves to the VPS and
#  Let's Encrypt will issue for it)
cp staging/Caddyfile.example staging/Caddyfile
docker compose -f docker-compose.staging.yml --env-file .env.staging --profile tls up -d
```

Caddy obtains certificates automatically. Also set
`TRUST_PROXY_HEADERS=true` in `.env.staging` and restart the app
(`docker compose ... up -d app`) so login rate-limiting/audit see real IPs.

## 4. Seed synthetic data and verify (task: post-deploy checks)

```bash
# Seed governorate/region/branches + synthetic officer, scoped manager, tickets
STAGING_SYNTHETIC=1 \
STAGING_ADMIN_EMAIL=dept-staging@rm.local \
STAGING_ADMIN_PASSWORD='staging-admin-123' \
STAGING_BASE_URL=http://127.0.0.1:8080 \
python3 scripts/seed-staging.py

# Automated smoke test (health, pages, login, session, tickets)
STAGING_BASE_URL=http://127.0.0.1:8080 bash scripts/smoke-staging.sh
# expect: SMOKE-PASS
```

Then verify manually in the browser (all of these are also covered by the
Playwright E2E job in CI against the identical stack):

- [ ] Login as `officer-staging@rm.local` / `staging-officer-123` → dashboard
      shows only the officer's own (synthetic) tickets.
- [ ] Login as `areamgr-staging@rm.local` / `staging-manager-123` → scoped
      visibility limited to the seeded branch.
- [ ] Login as `dept-staging@rm.local` → national visibility; Users and
      Geography admin pages accessible.
- [ ] Open a ticket → walk the lifecycle (approval → availability →
      movement → visit → report submit → correction → final decision).
- [ ] Open `/reporting/index.html?ticket=<code>` from the ticket → wizard
      prefills, draft saves centrally, iScore extract modal loads the parser
      (feed any small PDF; full synthetic-PDF parse test remains a known
      pre-launch item — see readiness audit §5b).

## 5. Backups on staging

Nightly logical dump + weekly restore rehearsal (matching-major client tools
required — see `docs/DEPLOYMENT.md` §5):

```cron
# crontab -e  (staging host): nightly 02:30 dump, keep 7 days of staging dumps
30 2 * * * cd /opt/risk-staging && set -a && . ./.env.staging && set +a && \
  PGHOST=127.0.0.1 PGPORT=${STAGING_DB_PORT:-5433} PGUSER=risk_app \
  PGPASSWORD=$POSTGRES_PASSWORD PGDATABASE=risk_management \
  BACKUP_DIR=/opt/risk-staging/backups BACKUP_RETENTION_DAYS=7 \
  ./scripts/backup.sh >> /var/log/risk-backup.log 2>&1
```

Weekly: run `./scripts/restore-check.sh` with the same `PG*` env and confirm
`RESTORE-CHECK-PASS`. Full restore procedure: `docs/DEPLOYMENT.md` §5.

## 6. Updates and rollback

- **Update:** `git pull` (or checkout the new ref) → take a fresh dump (§5) →
  `docker compose ... up -d --build`. Migrations apply automatically at boot.
- **Rollback:** check out the previous commit/tag, rebuild, start; if the new
  version applied migrations, restore the pre-deploy dump first
  (`docs/DEPLOYMENT.md` §7). The app drains connections gracefully on
  SIGTERM, so restarts do not drop in-flight submissions.

## 7. Remaining manual steps (yours)

1. **Choose and create the host** (§1) and approve the ~€6/mo spend.
2. **Domain (optional):** create the DNS A record, or use the free
   `staging.<IP>.nip.io` name in `STAGING_DOMAIN`.
3. **Run §3–§4 commands** on the host (or ask the agent to walk through the
   output with you step by step).
4. **Review and merge the PR** `arena/5d128b45-risk-management` → `main` when
   satisfied (agent will not merge without your approval). After merging,
   staging deploys should track `main`.
5. **Rotate legacy `cash` workflow tokens** in GitHub (external production
   repo — untouched by this workstream; see readiness audit §6).

No staging URL exists yet — it is created by step 3b (your chosen domain or
nip.io name) once the host is provisioned.
