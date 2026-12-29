# Risk Management System — Architecture & Integration Plan

Status: foundations implemented on branch `arena/5d128b45-risk-management`.
Sources inspected: `Risk-Management` @ `c94c348` (empty repo, README deleted) and
`cash` @ `636845c04824fd4b19697c667a9570eeb9824011` (cloned read-only for inspection;
the `cash` repository is **not** modified).

## 1. What exists in `cash` today (verified by inspection)

Static GitHub Pages site — no backend, no build step, all logic in browser JS.

| Component | Role |
|---|---|
| `index.html` (1,787 lines) | **Field-visit report wizard**: 8 steps (basic data → guarantors → client iScore → guarantor iScore → monthly obligations → investigation result → field visit → final evaluation) → HTML report preview → plain-text report for copying into Telegram. Draft auto-saved to `localStorage` (`fieldVisitReportDraft_v1`); copying the report clears the draft for the next client. |
| `iscore/assets/js/iscore-parser.js` | **iScore parsing engine** (`IscoreParser.analyzeText`, format detection, Arabic-date parsing, institution-code canonicalisation). Shared by the standalone iScore tool and embedded in the report wizard's "extract from credit inquiry PDF" modal (lazy-loads pdf.js; PDF parsed locally, binary never stored). |
| `iscore/` (codes search + extractor + rating table) | Credit-institution codes (1,075 records), 300–850 rating bands, full iScore PDF analyser with local IndexedDB history. |
| `access/access-gate.js` + `users.json` (1,797 entries) + `devices.json` (1,803 devices) | **Username-only gate — there is no password.** Anyone who knows a non-blocked username enters. Blocked/allowed state and device registrations live in JSON files in git, rewritten through the GitHub API with fine-grained tokens that CI injects into the served JS (i.e. tokens are shipped to every browser). New usernames are reported as GitHub Issues. |
| `admin/dashboard.html` (5,089 lines) | GitHub-API admin UI for users/devices; operator pastes a GitHub token into the page (cached in `localStorage`). |

Calculations/formulas that must be preserved exactly (all inside the vendored files,
untouched): monthly-obligations total `(obClient + obSpouse + obBusiness)` in
`generateReport()`/`buildPlainText()`, number/date formatting (`ar-EG` preview vs
`en-US` plain text), all iScore parser logic, rating bands and institution codes.

Verified dead code: `shareViaTelegram()` exists but no button calls it; in practice
users copy the plain text (`copyReport()`) and paste it into Telegram manually.
That manual workflow is preserved as-is.

## 2. Integration design (preservation-first)

The reporting module is **vendored byte-for-byte** into this repo at
`frontend/reporting/` (see `docs/REPORTING_PROVENANCE.md` + `docs/reporting-provenance.json`
for source commit, SHA-256 per file taken *before* patching, and the unified diff of the
few integration edits). Excluded on purpose — replaced by the new platform, never copied:

- `access/`, `admin/`, `users.json`, `devices.json`, `.github/` (GitHub-token auth model is
  unsafe for customer/credit data and is superseded by server-side auth, §4).

The *only* edits to vendored files are the minimum integration points, each marked
`RISK-INTEGRATION` and shown in `docs/reporting-integration.diff`:

1. `<script src="access/access-gate.js">` → `<script src="risk-bridge.js">` (3 pages).
2. One-line hooks so the bridge can sync drafts/results to the central DB:
   after `localStorage.setItem(...)` in `saveDraft()`, on report generation, and on copy.
3. Async init tweak: if opened from a ticket (`?ticket=…`), load the central draft first;
   the original restore flow is otherwise unchanged.

`risk-bridge.js` (new file, not part of `cash`) only: checks the platform session
(`GET /api/auth/me`), loads/saves the ticket-linked draft, submits the generated
`plain_text` + HTML snapshot **exactly as the original engine produced them**, and
pre-fills branch/client/officer/date from the ticket (only into empty fields).
It adds no calculations and changes no outputs. iScore history stays local IndexedDB
(as today — extracted PDF data never leaves the device except via the report the
officer consciously submits, which is the same content he already sends to Telegram).

**No email integration. No Telegram bot/API.** Telegram remains the manual channel.

## 3. Target architecture

```
Browser (RTL Arabic, white/blue) ──HTTPS──► Rust (axum) ──► PostgreSQL (single central DB)
  ├─ /            platform pages (dashboard, tickets, users, geo)
  ├─ /reporting/  vendored cash wizard + iScore tools (risk-bridge.js)
  └─ /api/*       JSON API — all data via PostgreSQL, never localStorage/JSON files/GitHub
```

- **Backend:** Rust + axum + sqlx (PostgreSQL), migrations in `migrations/`, Argon2id
  password hashing, JWT session in an `HttpOnly` cookie (`risk_session`), transactions
  with `SELECT … FOR UPDATE` on ticket actions, append-only activity + audit logs.
- **Frontend:** vanilla JS/CSS (same stack as `cash`, no build step), served by the Rust
  binary (`tower-http` `ServeDir`). Rationale: the existing product is vanilla RTL JS;
  a framework rewrite would endanger the preserved reporting module and add build risk
  for zero user benefit in phase 1.
- **Sync model:** one central DB — manager creates/updates ticket → officer sees it
  immediately; both edit the same row; every action writes ticket activity + audit rows
  in the same transaction. `localStorage` remains only as the wizard's offline draft
  cache (original behaviour), now mirrored to the server per ticket.

## 4. Auth, roles, visibility (enforced server-side)

- Login: company **email as username** + password (Argon2id). No mailbox/email features.
  No public registration; accounts are created by a Risk Department Manager or via the
  bootstrap CLI (`cargo run -- create-user …`). *Assumption flagged for confirmation.*
- Roles: `risk_officer`, `senior_risk_officer` (identical officer permissions);
  `risk_team_leader`, `risk_supervisor`, `risk_area_manager`, `risk_department_manager`
  (identical management permissions; only Department Manager additionally administers
  user accounts — *assumption flagged*).
- Officers see **only** tickets where `assigned_officer_id = them` — enforced in SQL and
  re-checked on every ticket-scoped endpoint (403 otherwise, incl. report draft/submit).
- Management visibility is by configurable geography scopes (`user_scopes`:
  governorate required, region/branch optional = wildcards downward) or national scope.
  Nothing regional is hardcoded; Egypt's 27 governorates are seeded as reference data,
  regions/branches are created by management per company structure.
- The old per-user device limit (`devices.json`, max 1) is **not** carried over:
  server sessions replace it. Re-introducing device management later is possible
  (sessions table) but is out of the requested scope. *Flagged decision.*

## 5. Ticket workflow implemented

Unique public code `RM-YYYY-######` (DB sequence) + UUID PK. Manager creates ticket
(geo, customer/guarantor, financing/application, officer, responsible manager, initial
schedule) → officer records external admin-approval outcome + customer availability
manually (no email) → unavailable ⇒ ticket stays open (`awaiting_reschedule`), manager
sets a new date (new `ticket_schedules` row, previous dates/reasons preserved) →
officer records movement/visit timestamps + opens the reporting module from the ticket →
report draft/submit via bridged `cash` wizard → manager reviews, may request correction,
records final evaluation amount + decision. Every transition writes a timestamped,
attributed `ticket_activities` row (+ `audit_logs` entry) in the same transaction.

## 6. Technical risks & blockers

1. **Sandbox has no Rust toolchain and cannot install one** (only github/npm/pypi egress;
   `static.rust-lang.org` is blocked; no cargo/psql/docker). Backend is written against
   stable axum 0.8/sqlx 0.8 APIs with runtime-checked queries (compiles without a live DB),
   but `cargo check/test` and live-PostgreSQL verification must run where the toolchain
   exists. Frontend JS is syntax-checked and served for preview here. *Not claimed done
   until compiled + migrated + exercised.*
2. **Legacy auth secrets:** `cash` ships GitHub tokens to browsers and stores usernames/
   emails/device-IDs in git. The new platform must treat `cash` credentials as legacy:
   rotate/revoke those tokens; do **not** migrate `users.json`/`devices.json` data into
   PostgreSQL as accounts (they contain no passwords — accounts are provisioned fresh).
3. **Sensitive data:** customer/credit data in PostgreSQL + report drafts — require TLS,
   `COOKIE_SECURE` in production, strong `JWT_SECRET`, DB backups/PITR, restricted DB
   network access. Never commit `.env` or real data (`.env.example` only).
4. **Vendored divergence:** future `cash` fixes won't auto-propagate. Mitigation: keep the
   provenance manifest + integration diff; re-vendor deliberately, re-apply only the
   marked bridge points.
5. **CDN dependency:** the iScore extractor loads `xlsx` from cdnjs (inherited verbatim).
   For offline/reliable operation, vendor it in a follow-up (also pin pdf.js versions).
6. **Single-draft semantics:** the wizard historically held one local draft per device.
   Ticket-scoped server drafts now resolve cross-device continuity; clearing behaviour
   after copy is preserved for the local cache while the submitted copy persists centrally.
7. **No rate-limit/lockout infra yet:** login failures are audit-logged and a small
   in-process limiter is included; production still needs edge rate-limiting (reverse proxy).
8. **Assignment invariants:** officers must hold an officer role, responsible managers a
   management role — enforced server-side; changing a user's role later does not rewrite
   historical tickets (by design, history is append-only).

## 7. Phased delivery (this branch)

1. Backend + DB foundation ✓ (crate, config, migrations, health, Docker Compose for Postgres)
2. Authentication + role-based authorization ✓ (login/logout/me/change-password, CLI users)
3. Governorates/regions/branches + user structure ✓ (seeded governorates, CRUD, scopes)
4. Central tickets: create/assign/list/detail + reporting bridge ✓
5. Scheduling history + activity/audit log ✓
6. Verification: JS syntax + vendoring-diff audit + pure-logic unit tests written;
   `cargo test` / live DB run pending a Rust environment (blocker #1).

Deferred (not requested / out of scope): email, Telegram API, device-limit re-creation,
public registration, password-reset e-mail flow (admin resets passwords instead).
