# GitHub Codespaces — temporary private staging

Runs the **full Risk-Management staging stack** (Rust app + PostgreSQL 16)
inside a GitHub Codespace for temporary, private testing with **synthetic
data only**. Nothing is installed on your machine (no admin rights needed —
everything runs in the browser-based codespace), and no changes to the
application, compose stack, or CI workflows were required: the existing
`docker-compose.staging.yml`, `staging/db-init/`, `staging/db-hardening.sql`,
`scripts/seed-staging.py`, and `scripts/smoke-staging.sh` are reused as-is
via Docker-in-Docker, mirroring `docs/STAGING_DEPLOYMENT.md` §3–§4 and the
CI staging job.

## Free quota requirements (GitHub Free personal account)

- Included monthly: **120 core-hours + 15 GB-months storage**; on the
  default 2-core machine that is **60 runtime hours/month**
  (4-core machine = 30 hours). The quota resets monthly.
- **No payment method needed:** with none on file, usage is simply blocked
  once the quota is exhausted until the next cycle — you cannot be charged.
- Organization/enterprise plans include no free Codespaces quota, so use a
  personal account (this repo qualifies).
- Stop the codespace when finished: compute is billed only while active,
  storage accrues while the codespace exists. Idle auto-stop defaults to
  30 minutes (customizable), and any single run is capped at 12 hours.
- First-ever start also burns some quota building the app image
  (a few minutes on 2 cores); re-runs reuse the built image.

## Quick start

1. On GitHub, open this repo (branch `main`) → **Code → Codespaces →
   Create codespace**. (Or from VS Code: *Dev Containers: Reopen in
   Codespace*.) Creation runs `post-create.sh`, which generates the
   synthetic credentials file and warms the Cargo cache.
2. In the codespace terminal:

   ```bash
   ./.devcontainer/start-staging.sh
   ```

   This generates `.env.staging` (gitignored) from
   `.devcontainer/codespace.env`, starts PostgreSQL 16, applies migrations
   as `risk_migrator`, applies `staging/db-hardening.sql`, starts the app
   as restricted `risk_app`, bootstraps the synthetic department manager,
   seeds synthetic data, and runs the smoke test (`SMOKE-PASS` expected).
3. Open the **Ports** tab and open port **8080**. Visibility is explicitly
   **private**: only you, signed in to GitHub, can reach it. Never change
   it to Public (public ports are reachable by anyone, unauthenticated).

## Persistence

- PostgreSQL data lives in the `staging_risk_pgdata` Docker volume inside
  the codespace and survives stop/start cycles. Re-running
  `start-staging.sh` after a restart is safe (everything is idempotent).
- Stopped codespaces are auto-deleted after 30 days by default — enable
  **Keep codespace** in your Codespaces settings to retain one indefinitely
  (storage quota still accrues; synthetic data is only a few GB).
- A codespace **rebuild** wipes Docker volumes: re-running the start script
  recreates and re-seeds everything from scratch.

## Credentials (synthetic, codespace-local)

`.devcontainer/codespace.env` (mode `600`, gitignored, never printed) is
the single source of truth: DB passwords, `JWT_SECRET`, and the synthetic
admin/officer/manager passwords for seed/smoke. `.env.staging` is
regenerated from it on every start — don't hand-edit it. To rotate:
`docker compose -f docker-compose.staging.yml --env-file .env.staging down -v`,
delete `.devcontainer/codespace.env`, re-run the start script.

## Teardown

```bash
docker compose -f docker-compose.staging.yml --env-file .env.staging down      # keep data
docker compose -f docker-compose.staging.yml --env-file .env.staging down -v   # wipe data
```

Then stop the codespace itself to stop quota burn.

## Troubleshooting

- **“Docker daemon not reachable”** — the docker-in-docker daemon may still
  be starting; wait a few seconds and re-run `./.devcontainer/start-staging.sh`.
- **App not healthy** — `docker compose -f docker-compose.staging.yml --env-file .env.staging logs --tail=50 app`.
- **Port 8080 not listed / not reachable** — check the Ports tab: 8080 must
  be forwarded with visibility **Private** (set in `devcontainer.json`).
- **Quota exhausted** — usage blocks (no charge without a payment method)
  until the monthly reset; stop idle codespaces and delete unused ones.

## Scope note

This is a *temporary testing* environment owned by one GitHub user — it is
not a shared/team staging server (private ports are creator-only) and not a
substitute for the VPS deployment in `docs/STAGING_DEPLOYMENT.md`.
