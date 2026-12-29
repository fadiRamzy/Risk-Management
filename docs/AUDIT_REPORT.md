# Independent Audit Report — Risk Management Platform

- **Audited commit:** `649c26d` (branch `arena/5d128b45-risk-management`), plus the audit fixes in the following commit.
- **Production protection honored:** `fadiRamzy/cash` was accessed **read-only** (local clone inspected at commit `636845c04824fd4b19697c667a9570eeb9824011`, working tree clean, no commands that write to the remote). Nothing was committed, pushed, deployed, or changed there. All changes below are inside `Risk-Management` only. Telegram remains manual; no bot/API was added. Nothing was merged or deployed.
- **Execution truth:** Rust compilation and PostgreSQL integration tests **did not run** — this sandbox has no `cargo`/`rustc`/`psql`/`docker`, and egress to `static.rust-lang.org` is blocked (verified: SSL connect fails), so the toolchain cannot be installed here. Everything claimed as "passed" below was actually executed in this audit (hash/diff verification, jsdom behavioral tests, grep inventories). Rust-side fixes were verified by targeted grep/diff review only and still require `cargo test` + a live-PostgreSQL smoke run (see Next steps).

## Verdict

The architecture is sound (central PostgreSQL, server-side authZ, vendored reporting preserved byte-for-byte), but the audit found **one critical class of defects**: six ticket state-machine assertions were written without `?`, so they compiled (must-use warning) yet **never executed** — state checks could be bypassed. All six are fixed. The reporting bridge also had a real integration bug (ticket prefill silently failed) plus two robustness flaws (unhandled rejection on 401, unbounded fetch). All fixed and re-tested by execution. The backend still needs its first real compile + database run before any production use.

## Passed checks (executed evidence)

1. **Reporting hashes:** all 15 vendored files match `docs/reporting-provenance.json` (original SHA-256 vs `cash@636845c`, vendored SHA-256 vs manifest). Only `index.html`, `iscore/index.html`, `iscore/tools/extractor.html` differ from source — exactly the documented integration points.
2. **Integration diff integrity:** regenerated `diff -u` between pristine `cash` files and vendored copies is **byte-identical** to committed `docs/reporting-integration.diff` (3,273 bytes): access-gate→bridge script swap (×3), one-line draft-mirror hook after original `localStorage.setItem`, hooks in `generateReport()`/`copyReport()`, async init awaiting bridge preload. Excluded legacy files (`users.json`, `devices.json`, `admin/`, `access/`) confirmed absent from the vendored tree.
3. **Report behavior equivalence (executed in jsdom, original vs vendored):** identical fixtures driven through both pages produced **byte-identical** `buildPlainText()` output, `generateReport()` HTML, and report meta across 3 scenarios (renewal client with guarantor + client/guarantor credit records + HTML-escaping payload; no-credit-record scenario; zero-obligations scenario). Obligations total (`obClient+obSpouse+obBusiness`), number/date formatting, and credit tables therefore unchanged.
4. **iScore parser equivalence (executed):** `canon`, `toNumber`, `fmtNumber`, `parseArabicDate`, `detectFormat`, `collapse`, `cleanExtracted`, and `analyzeText` (empty report, modulo timestamp) produce identical results on both copies; the parser file is also hash-identical.
5. **Bridge integration (executed against a fake central API in jsdom, 17 checks):** after fixes — ticket prefill (branch/client/officer/date), draft mirror PUT, submit POST carrying the engine's plain text **verbatim** plus HTML snapshot, copy-to-clipboard text identical to engine output, submitted data cleared from the local draft by the original reset flow (fresh empty draft re-saved by original `goToStep`, as in `cash`), 401 → login redirect with **no preview bypass and no submits**, stalled API → preview overlay after the 10s timeout (~9.9s measured) and dismissible.
6. **Route/auth inventory:** 29 routes; only `POST /api/auth/login` and `GET /api/health` are public by design. Every other handler takes `AuthUser`; officer endpoints re-check assignment, management endpoints re-check scope, user administration is Department-Manager-only. No DELETE routes exist.
7. **History immutability (static):** no `UPDATE`/`DELETE` SQL against `ticket_activities`, `ticket_schedules`, or `audit_logs` anywhere in `src/`; no API mutates them. Ticket/report updates are versioned/append-only by design.
8. **Secrets scan:** no tokens/private keys in the repo tree; `.env.example` contains placeholders only; `.gitignore` covers `.env`; `.dockerignore` added by this audit.
9. **SQL static review:** parameterized queries throughout (dynamic lists use sqlx `QueryBuilder` binds); FK delete behavior sane (RESTRICT on people/geo, SET NULL on optional region/recorders, CASCADE on ticket-owned history); seed migration contains exactly the 27 governorates with distinct codes; every `fetch_one` is on a SELECT or `INSERT … RETURNING`.
10. **Frontend escaping review:** all platform `innerHTML` sinks interpolate only `RM.esc(...)`-escaped values or fixed strings (status badges from a fixed map; date formatters escape non-conforming input).

## Failed checks — defects found and fixed in this audit

| # | Severity | Defect | Fix (this audit) | Verification |
|---|---|---|---|---|
| F1 | **Critical** | Six state assertions missing `?` (compiled but never ran): `reschedule` (could reschedule closed/in-progress tickets), `record_availability` (could overwrite a **closed** ticket back to scheduled/awaiting_reschedule), `officer_transition` (movement/visit start/complete in any status), `request_correction` (could reopen a closed ticket), `final_decision` (could overwrite a closed ticket's decision), `cancel_ticket` (`assert_open` ignored) | Added `?` to all six in `src/tickets.rs` | Grep re-scan clean; diff reviewed. **Not compile-verified** (no toolchain) |
| F2 | High | Bridge ticket prefill silently failed: `loadTicket()` read `branch_name` etc. from the top level, but the detail endpoint wraps the ticket as `{ticket:{...}}` | Unwrap `payload.ticket` in `risk-bridge.js` | Executed: prefill repro failed before, passes after |
| F3 | Medium | Bridge left an unhandled promise rejection on 401 (thrown after redirect); a stalled API could hang wizard init forever (no fetch timeout) | 401 path now resolves `null` after redirect; all bridge fetches bounded by a 10s `AbortController` timeout | Executed: 401 scenario clean (no crash, redirect attempted, no submits); hung-API scenario shows overlay at ~9.9s |
| F4 | Medium | On first open (no draft), wizard init overwrote the prefilled `visitDate` with today | Bridge re-applies the ticket date over the today-default when no draft was loaded | Executed: date prefill passes |
| F5 | Medium | Login rate-limiter used `Mutex::lock().unwrap()` on request paths — a poisoned lock would panic subsequent logins | Poison-safe `unwrap_or_else(\|e\| e.into_inner())` (×3, `src/state.rs`) | Static/diff review only |
| F6 | Medium | Unknown-email login returned faster than wrong-password (account-enumeration timing oracle) | Dummy Argon2id verify (result discarded) on the unknown-user path; dummy PHC generated with matching params (m=19456,t=2,p=1) and format-verified | Static/diff review only |
| F7 | Low | Any management role could read every user's phone + employee code via the directory endpoints | `phone`/`employee_code` blanked unless viewer is the owner or Risk Department Manager (`src/users.rs`); frontend grep confirms only the Department-Manager page consumes them | Static review of all frontend call sites |
| F8 | Low | Column-decode errors leaked internal detail (`bad column …: <sqlx error>`) to clients | Log server-side (`tracing::error!`), return generic `internal data error` (`src/tickets.rs`) | Static/diff review only |
| F9 | Low | `assign_ticket` checked `assert_open` only pre-transaction; a concurrent final decision could close the ticket mid-assign | Re-check `assert_open` on the locked row inside the transaction | Static/diff review only |
| F10 | Low | Compile-risk: `serde_json::Value` bound by reference in 5 places; Dockerfile `COPY Cargo.lock*` fails when the lockfile is absent | Bind owned clones (`src/audit.rs`, `src/reports.rs`, `src/tickets.rs`); Dockerfile copies `Cargo.toml` only + plain `cargo build --release`; added `.dockerignore` | Static review; Docker build **not** run |
| F11 | Low | `COOKIE_SECURE=false` (dev default) had no loud signal in production | Startup `tracing::warn!` when secure cookies are off (`src/main.rs`) | Static review only |

Also fixed incidentally: the login JSON response still returns the Bearer token for API clients (unchanged behavior, noted below).

## Security issues remaining (reported, deliberately not changed in this audit)

1. **Sequential public ticket codes** (`RM-2026-000001`…) are enumerable; officers probing a code get 403 vs 404, an existence oracle. Data access is still correctly denied — this is metadata leakage only. Fixing properly (unguessable codes or uniform 404) changes API behavior and needs a product decision.
2. **Report submission is permissive** about ticket status (any non-closed status, e.g. before visit timestamps exist). Tightening to post-visit statuses aligns with the spec workflow but changes officer UX ordering — needs a product decision.
3. **`X-Forwarded-For` is trusted blindly** for the login limiter/audit IPs. Behind a non-trusted proxy this allows limiter spoofing. Deployment must terminate at a trusted proxy or strip the header.
4. **No security headers** (CSP etc.) on static/API responses. A strict CSP needs care because pages use inline scripts; rollout needs its own tested change.
5. **In-process login limiter** is per-instance (resets on restart, not shared across replicas). Production edge rate-limiting still required.
6. **Logout does not revoke** the JWT (stateless; valid until expiry unless `token_version` is bumped by password/role changes). Documented behavior; acceptable for phase 1, revisit for sensitive deployments.
7. **Search `LIKE` wildcards:** `%`/`_` in the ticket search term act as SQL wildcards — only widens results *within* the caller's already-authorized set. Low risk.
8. **Database role separation absent:** the single app DB user owns the tables and could `UPDATE`/`DELETE` history rows if compromised. Production should run migrations as owner and the app as a least-privilege role with history tables append-only (`REVOKE UPDATE,DELETE`).
9. **`COOKIE_SECURE=false` default** remains for local dev (now warned at startup). Production must set it behind HTTPS.
10. **Legacy `cash` tokens:** the old GitHub tokens injected into `cash` Pages JS must be treated as exposed — rotate/revoke them in the `cash` repo settings (outside this audit's write scope).

## Untested checks (and why)

| Check | Why not tested |
|---|---|
| **Rust compilation (`cargo check/build`)** | No toolchain in sandbox; egress to `static.rust-lang.org` blocked (SSL failure verified). Code was audited for the known risk spots (axum 0.8 `{id}` params, `State`/`FromRequestParts`, sqlx runtime queries + `QueryBuilder`, `&mut Transaction`→`&mut PgConnection` deref coercion, jsonwebtoken 9 HS256 pinning, argon2 0.5 re-exports, `sqlx::migrate!` path) — but a first compile may still surface small errors (e.g. exact `QueryBuilder::new`/`Header::default` signatures). Not claimed passed. |
| **PostgreSQL integration** (migrations apply, FK/triggers fire, workflow end-to-end, officer-isolation over HTTP) | No PostgreSQL server, `psql`, or Docker available here. SQL was statically reviewed only. |
| **Live role/endpoint penetration tests** (direct-API access to unassigned tickets per role) | Requires the running server above. Authorization code paths were inventoried handler-by-handler instead. |
| **Docker image build** | Docker unavailable here. |
| **Full iScore PDF report parsing fixture** | Helpers + empty-report equivalence executed; full-report parsing is proven by byte-identical parser file (hash) rather than a realistic Arabic PDF fixture. |
| **Browser E2E** | jsdom used as substitute (scripts executed, clipboard/localStorage shimmed). Real-browser check still recommended. |

Unit tests exist in the Rust code (`authz` scope matrix, password round-trip/policy, money/date parsing) but likewise did not run.

## Files changed by this audit

- `src/tickets.rs` — F1 (×6), F8, F9, F10 bind
- `src/auth.rs` — F6 dummy-hash timing mitigation
- `src/state.rs` — F5 poison-safe locking
- `src/users.rs` — F7 field redaction
- `src/audit.rs`, `src/reports.rs` — F10 owned Value binds
- `src/main.rs` — F11 cookie warning
- `frontend/reporting/risk-bridge.js` — F2, F3, F4 (platform-owned file; vendored `cash` files untouched — hashes re-verified after)
- `Dockerfile`, `.dockerignore` (new) — F10
- `docs/AUDIT_REPORT.md` (new) — this report

Vendored reporting files: **unchanged** by this audit (SHA-256 re-verified against the manifest after all bridge edits).

## Deployment readiness — still needed for real production

1. First successful `cargo build` + `cargo test` with a real toolchain; commit the generated `Cargo.lock`.
2. PostgreSQL 16 provisioned with backups/PITR, restricted network access, separate migrator/app roles (history append-only), `JWT_SECRET` from a secrets manager (≥32 chars), `COOKIE_SECURE=true` behind HTTPS, reverse-proxy rate limiting on `/api/auth/login`.
3. Trusted-proxy header policy (see Security #3); monitoring/log aggregation for `audit_logs` + app logs; alerting on auth failures.
4. Seed via CLI: Department Manager (national) → regions/branches → manager/officer accounts with scopes. **Do not** import `cash`'s `users.json`/`devices.json` as accounts (they hold no passwords).
5. Decisions pending: sequential-code exposure (#1), report-submit status policy (#2), CSP rollout (#4), session revocation on logout (#6).
6. Rotate the legacy `cash` GitHub tokens (exposed via Pages JS injection).

## Recommended next steps (ordered)

1. On a machine with Rust + PostgreSQL: `cargo test`, run migrations, boot the server, and execute a role-matrix smoke test (officer A must 403 on officer B's ticket via direct API call; scoped manager must not see out-of-scope tickets; full workflow create→approve→availability→postpone→visit→report→correction→final decision).
2. Rotate legacy `cash` tokens; remove/ignore old Pages deployment secrets.
3. Production hardening per the checklist above (DB roles, backups, TLS, headers decision).
4. Product decisions on Security #1, #2, #6.
5. Only then consider feature work (device sessions, notifications, bulk import) — none was added during this audit.

**Bottom line:** reporting preservation is proven by execution; the bridge is now executed-verified against a fake API; the critical state-assertion defects are fixed in code. The system is **not** production-verified until it compiles and passes the live database role-matrix test in step 1.
