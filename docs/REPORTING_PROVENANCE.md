# Reporting module provenance (vendored `cash` code)

The field-visit reporting system from **https://github.com/fadiRamzy/cash.git**
(commit `636845c04824fd4b19697c667a9570eeb9824011`, the commit inspected before integration) is vendored
into this repository under `frontend/reporting/` so the Risk Management platform can host
it without modifying the `cash` repository and without rewriting the reporting engine.

- Machine-readable manifest (SHA-256 of every file **before** patching and **after** vendoring):
  `docs/reporting-provenance.json`
- Exact unified diff of every integration edit: `docs/reporting-integration.diff`
  (3 files touched: `index.html`, `iscore/index.html`, `iscore/tools/extractor.html`).

## What was NOT vendored (replaced by the platform, on purpose)

`access/access-gate.js`, `admin/dashboard.html`, `users.json`, `devices.json`, `.github/`
— the GitHub-token/JSON-file access model is unsafe for customer credit data and is
superseded by server-side email+password authentication with role/geography authorization
in PostgreSQL. No accounts, device records, or tokens were migrated from those files.

## Integration edits (the complete list — nothing else was changed)

1. `<script src="access/access-gate.js">` replaced by `<script src="risk-bridge.js">`
   (and the equivalent relative paths in the two iScore pages). `risk-bridge.js` is new
   platform code: it redirects to the unified login when the central API answers 401.
2. In the wizard's `saveDraft()`: one guarded line after the original
   `localStorage.setItem(...)` mirrors the draft to the ticket on the server.
3. In `generateReport()` and at the top of `copyReport()`: guarded calls that persist the
   report snapshot (`plain_text` + HTML) exactly as the original engine produced it.
   No formula, formatting, or output was altered.
4. The wizard init listener became `async` solely to await the bridge's central-draft
   preload before the original restore flow runs.

All other vendored files are byte-identical to the source commit (see manifest), including
`iscore/assets/js/iscore-parser.js`, pdf.js, `codes.json`, and `rating.json`.

## Files

| Path (under `frontend/reporting/`) | Source bytes | Treatment |
|---|---:|---|
| `index.html` | 92809 | integrated (see diff) |
| `iscore/assets/css/styles.css` | 16243 | verbatim |
| `iscore/assets/icons/icon-192.png` | 3532 | verbatim |
| `iscore/assets/icons/icon-512.png` | 10259 | verbatim |
| `iscore/assets/js/app.js` | 16845 | verbatim |
| `iscore/assets/js/history-db.js` | 4342 | verbatim |
| `iscore/assets/js/iscore-parser.js` | 29309 | verbatim |
| `iscore/assets/vendor/pdfjs/pdf.min.js` | 377116 | verbatim |
| `iscore/assets/vendor/pdfjs/pdf.worker.min.js` | 1133660 | verbatim |
| `iscore/data/codes.json` | 204830 | verbatim |
| `iscore/data/rating.json` | 670 | verbatim |
| `iscore/index.html` | 5819 | integrated (see diff) |
| `iscore/manifest.json` | 1027 | verbatim |
| `iscore/service-worker.js` | 1843 | verbatim |
| `iscore/tools/extractor.html` | 31526 | integrated (see diff) |

## Updating the vendored copy later

Re-copy from a pinned `cash` commit, re-apply only the four edits above, regenerate
`docs/reporting-provenance.json` + `docs/reporting-integration.diff`, and review the diff
before merging. Never edit reporting calculations/formulas in the vendored copy.
