#!/usr/bin/env python3
"""Verify the vendored reporting module against the original cash source.

Usage:
  python3 scripts/verify-provenance.py <cash_dir> <reporting_dir> \
      <manifest.json> <integration.diff>

Checks (read-only w.r.t. the cash clone):
  * cash HEAD (if it is a git checkout) equals the manifest source_commit
  * every manifest file: SHA-256(cash file) == sha256_original and
    SHA-256(vendored file) == sha256_vendored
  * regenerated unified diff for the 3 patched files == committed diff
  * legacy secret-bearing files (users.json, devices.json, admin/, access/)
    are absent from the vendored tree, and the only extra file is the
    platform-owned risk-bridge.js
Exits non-zero on any mismatch.
"""
import hashlib
import json
import pathlib
import subprocess
import sys

PATCHED = ["index.html", "iscore/index.html", "iscore/tools/extractor.html"]
ALLOWED_EXTRA = {"risk-bridge.js"}
BANNED = ["users.json", "devices.json", "admin", "access"]


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def main() -> int:
    if len(sys.argv) != 5:
        print(__doc__)
        return 2
    cash_dir = pathlib.Path(sys.argv[1])
    reporting_dir = pathlib.Path(sys.argv[2])
    manifest = json.loads(pathlib.Path(sys.argv[3]).read_text(encoding="utf-8"))
    committed_diff = pathlib.Path(sys.argv[4]).read_text(encoding="utf-8")
    failures = []

    git_dir = cash_dir / ".git"
    if git_dir.exists():
        head = subprocess.run(
            ["git", "-C", str(cash_dir), "rev-parse", "HEAD"],
            capture_output=True, text=True,
        ).stdout.strip()
        if head != manifest["source_commit"]:
            failures.append(f"cash HEAD {head} != manifest {manifest['source_commit']}")
        else:
            print(f"OK cash HEAD == {head}")

    for rel, meta in sorted(manifest["files"].items()):
        original = cash_dir / rel
        vendored = reporting_dir / rel
        if not original.exists():
            failures.append(f"{rel}: missing in cash source")
            continue
        if not vendored.exists():
            failures.append(f"{rel}: missing in vendored tree")
            continue
        if sha256(original.read_bytes()) != meta["sha256_original"]:
            failures.append(f"{rel}: original hash mismatch vs manifest")
        if sha256(vendored.read_bytes()) != meta["sha256_vendored"]:
            failures.append(f"{rel}: vendored hash mismatch vs manifest")

    # Regenerate the integration diff and compare byte-for-byte.
    prefix = manifest["source_commit"][:7]
    parts = []
    for rel in PATCHED:
        r = subprocess.run(
            ["diff", "-u",
             "--label", f"a/{rel} (cash@{prefix})",
             "--label", f"b/frontend/reporting/{rel}",
             str(cash_dir / rel), str(reporting_dir / rel)],
            capture_output=True, text=True,
        )
        parts.append(r.stdout)
    if "".join(parts) != committed_diff:
        failures.append("regenerated integration diff != committed docs/reporting-integration.diff")

    on_disk = {
        str(p.relative_to(reporting_dir)).replace("\\", "/")
        for p in reporting_dir.rglob("*") if p.is_file()
    }
    expected = set(manifest["files"]) | ALLOWED_EXTRA
    for extra in sorted(on_disk - expected):
        failures.append(f"unexpected extra vendored file: {extra}")
    for missing in sorted(expected - on_disk - ALLOWED_EXTRA):
        failures.append(f"missing vendored file: {missing}")
    for banned in BANNED:
        if (reporting_dir / banned).exists():
            failures.append(f"banned legacy path present in vendored tree: {banned}")

    if failures:
        print("PROVENANCE FAILURES:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print(f"OK provenance verified: {len(manifest['files'])} files, diff identical, no banned paths")
    return 0


if __name__ == "__main__":
    sys.exit(main())
