# UI & Workflow Acceptance Audit — 2026-12-29

Branch: `arena/5d128b45-risk-management` · Final verified commit: see git log (CI run [52491169464](https://github.com/fadiRamzy/Risk-Management/actions/runs/52491169464) — all 9 jobs green).
Scope: review the complete platform as a user experiences it. No new features were added; only confirmed defects were fixed. `cash` was not touched (HEAD still `636845c04824fd4b19697c667a9570eeb9824011`; CI fetches it read-only for provenance hashing).

## Methods (all executed, disposable test data only)

1. **Contract audit (static):** every frontend fetch/link/form checked against the Rust route table and request/response structs in `src/`.
2. **jsdom harness** (`/tmp/acceptance/ui-harness.js`, faithful mock API): 71 DOM/interaction checks across all six platform pages.
3. **Real-browser E2E** (`tests-e2e/run.mjs`, Playwright + system Chrome → real Rust backend + PostgreSQL 16 in CI): seed + 14 screens, all passing.
4. **Reporting equivalence suites re-run:** original-vs-vendored jsdom behavior test and bridge fake-API test — both PASS (vendored bytes unchanged; proven by the CI provenance job: 15/15 SHA-256 + identical integration diff).

## Screen-by-screen results

### 1. Login (`/login.html`) — ✅ working (1 defect fixed)
- Email + password against the central API; wrong password shows an inline error and stays put; correct login redirects to the dashboard (or a safe `next` target).
- Already-authenticated visits redirect straight to the platform; session persists across reloads (HttpOnly cookie, 12 h JWT).
- **Fixed:** post-login `next` accepted protocol-relative URLs (`//evil.com`) — now only same-site absolute paths are honored (`cf6d341`).
- Session expiration = JWT `exp` (12 h, server-enforced); logout revokes the token server-side (browser-verified: protected pages bounce to login after logout).

### 2. Dashboard / ticket list (`/index.html`) — ✅ working
- Role-personalized title; server-scoped lists (officer sees assigned only); search, status, governorate, branch, officer, and date filters all reach the API with correct parameter names; pagination via “load more”; row click and “فتح” button open the ticket.
- Stats cards count the currently loaded page and are labeled as such (“تذاكر معروضة هنا”).

### 3. Create ticket (`/ticket-new.html`) — ✅ working
- Governorate → region → branch cascading selects; officer/manager dropdowns populated by role; optional visit date + schedule reason; customer/guarantor/financing fields map 1:1 to the API struct (verified at the wire level in jsdom and in Chrome).
- Officers are blocked in the UI (notice instead of form) and by the server (403).
- Submit redirects to the new ticket detail; the assigned officer sees it immediately (browser-verified).

### 4. Ticket detail — officer experience (`/ticket.html`) — ✅ working (1 defect fixed)
- Assigned officer only: panel shows exactly the backend-allowed actions for the current status.
- Administrative approval recorded manually (external step); availability form stays disabled until approval is recorded (backend also 409s); “unavailable” → manager-reschedule state; movement → visit start → visit complete buttons follow the backend transition table exactly; notes (incl. credit-report comment) append to the activity log.
- Schedule history table shows every date/reason/setter (append-only); activity timeline shows actor + timestamp for every action.
- **Fixed:** on closed/cancelled tickets the officer action forms were still rendered (every submit would 409). They are now hidden using the backend-provided `can_record_officer_actions` permission (`cf6d341`).

### 5. Ticket detail — management experience — ✅ working
- Reassign officer/manager; reschedule (new date appended to history, availability reset to “unknown”); request correction on a submitted report; record final evaluation amount + decision (closes ticket); cancel with reason.
- All forms post the exact fields the API structs declare (verified in jsdom at the wire level and in Chrome end-to-end).

### 6. Reporting module (`/reporting/?ticket=…`) — ✅ working, logic untouched
- Opens from the ticket (officer panel button) with the unified session (401 → login; API-down → dismissible local preview, never a silent bypass).
- Ticket prefill into empty wizard fields: branch, client name, visit date, officer name.
- Wizard: all 8 original steps present; traversed 1→8 in a real browser filling each step’s required fields (tabs are display-only in the original; Next/Prev drive, as in production `cash`).
- iScore: `IscoreParser` + pdf.js lazy-load when a PDF is chosen in the extraction modal (original design) — browser-verified load; parsing functions are byte-identical to production (provenance hashes + jsdom equivalence). A real customer PDF was not fed through Chrome in this audit; the parse pipeline code is unchanged and proven equivalent in jsdom.
- Calculations/output: `buildPlainText()` generation verified in Chrome; full plain-text/HTML equivalence (incl. obligations totals) verified in jsdom against the original.
- Central persistence: wizard draft edits sync to `GET/PUT /report-draft` (browser-verified round-trip); generated/copied reports submit verbatim text + HTML snapshot as versioned records (v1 → correction → v2 verified).
- Copy-to-clipboard remains the original manual flow (officer pastes into Telegram manually; no bot/API added).

### 7. Users (`/users.html`) — ✅ working
- Department Manager only (UI notice + server 403): create user (role, scope mode, geography scope builder with chips), edit user (role/scope/active/phone/code), temporary-password reset (revokes sessions).
- Phone/employee-code redaction for non-privileged viewers verified at API level (previous round) and respected by the UI.

### 8. Geography (`/geo.html`) — ✅ working (1 defect fixed)
- Governorates (27 seeded), regions, branches: list/filter/create wired correctly; `include_inactive` honored.
- **Fixed:** region/branch create forms were shown to officers (always 403). Forms now hidden for non-management roles (`cf6d341`); governorate creation remains Department-Manager-only.

### 9. Roles & geographic visibility (browser-verified) — ✅ working
All six roles exercised in Chrome: Risk Officer / Senior Risk Officer identical (assigned tickets only; unassigned → 404 page with no content); Team Leader / Supervisor / Area Manager / Department Manager operationally identical; scoped Area Manager sees only their branch (dashboard + direct-URL 404); national managers see everything. Server enforcement backs every UI rule (integration suite, previous round).

### 10. Interface quality — ✅ working, minor observations
- White/blue theme aligned with `cash` (`#1C5EA8`), Arabic RTL throughout (`lang="ar" dir="rtl"`, logical CSS properties), viewport meta + 640 px breakpoint; mobile (390 px) layout verified with no horizontal page overflow.
- Every link/button/form target exists and works (no dead controls found besides the fixed items above); statuses/badges consistent between list and detail.
- Observation (not changed — redesign needs approval): the font stack is `Times New Roman, serif`, which has no Arabic glyphs, so Arabic text falls back to the system font. Functionally fine; a dedicated Arabic webfont would be a design change.

## Critical defect found & fixed

**`frontend/assets/api.js` shadowed its own helper** (`9ba6ae1`): the IIFE declared `function api()` and then `var api = {…}`; after assignment, every internal bare `api(...)` call (`requireSession`, `postJson`, `putJson`, `patchJson`, `logout`) resolved to the RM object and threw `TypeError: api is not a function`. In a real browser this broke **login submit and every authenticated page’s initialization**. The helper is renamed `apiCall` (`RM.api` still exposes it). Caught by the jsdom harness before the browser suite; the browser suite then passed end-to-end.

## Remaining gaps / notes (no code changes made)

- **No self-service change-password screen.** The backend endpoint exists (`POST /api/auth/change-password`, tested), but the UI offers only Department-Manager temp-password resets. Adding a profile screen is a feature decision — needs approval.
- **Report versioning on copy:** the bridge submits on both *generate* and *copy*, so generating then copying creates two identical versions (v1, v2). Harmless (latest content identical) but noisy; tightening to submit-on-copy only would change bridge behavior — left as-is pending product decision.
- **Session expiry UX:** 12 h JWT with no warning/refresh prompt; expiry surfaces as a login redirect (with `next` return). Acceptable; a warning banner would be a new feature.
- **Dashboard stats** reflect the loaded page only (labeled honestly); server-side aggregate counters would be a backend feature.
- **iScore PDF end-to-end in Chrome** verified for library loading + modal wiring; full PDF→form import exercised via jsdom equivalence (identical bytes/functions), not with a real customer PDF in Chrome.
- Sequential ticket codes remain enumerable in principle (mitigations: auth required + uniform 404) — unchanged from previous round.

## Files changed in this audit

Product fixes: `frontend/assets/api.js`, `frontend/login.html`, `frontend/ticket.html`, `frontend/geo.html`.
Tests/tooling: `tests-e2e/run.mjs`, `tests-e2e/package.json`, `.github/workflows/ci.yml` (Browser E2E job), `scripts/ci-annotate.py` (E2EFAIL annotations).
Commits: `cf6d341` (UI fixes), `9ba6ae1` (api.js critical fix), `1e16f76`…`a80cb0d` (E2E suite), plus this report.
`frontend/reporting/**` — **unchanged** (hash-verified against `cash@636845c` in CI).
