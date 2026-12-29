#!/usr/bin/env python3
"""Syntax-check all platform frontend JS with Node.

Checks standalone files plus every inline <script> block in the platform
pages and the vendored reporting wizard. Exits non-zero on any failure.
Run from the repository root:  python3 scripts/check-frontend-syntax.py
"""
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent

STANDALONE = [
    ROOT / "frontend" / "assets" / "api.js",
    ROOT / "frontend" / "reporting" / "risk-bridge.js",
]

HTML_FILES = sorted((ROOT / "frontend").glob("*.html")) + [
    ROOT / "frontend" / "reporting" / "index.html"
]


def check_file(path: pathlib.Path) -> bool:
    result = subprocess.run(
        ["node", "--check", str(path)], capture_output=True, text=True
    )
    if result.returncode != 0:
        print(f"FAIL {path}\n{result.stderr}")
        return False
    return True


def main() -> int:
    failures = 0
    checked = 0
    for f in STANDALONE:
        checked += 1
        if not check_file(f):
            failures += 1
    with tempfile.TemporaryDirectory() as tmp:
        for html in HTML_FILES:
            text = html.read_text(encoding="utf-8")
            for i, block in enumerate(re.findall(r"<script>(.*?)</script>", text, re.S)):
                tmp_file = pathlib.Path(tmp) / f"{html.stem}-{i}.js"
                tmp_file.write_text(block, encoding="utf-8")
                checked += 1
                if not check_file(tmp_file):
                    print(f"  ^--- inline script #{i} in {html.relative_to(ROOT)}")
                    failures += 1
    print(f"checked {checked} JS blocks, failures: {failures}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
