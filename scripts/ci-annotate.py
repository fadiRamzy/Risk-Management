#!/usr/bin/env python3
"""Turn cargo/clippy/test output into GitHub Actions error annotations.

CI raw logs are not downloadable from the sandbox (signed log URLs), but
annotations created via `::error` workflow commands are readable through
the REST API. This script scans a captured cargo log (ANSI-stripped) for
error lines (with rustc `--> file:line:col` locations where present),
test panics/failures, and always emits a heartbeat summary annotation.
Usage: python3 scripts/ci-annotate.py <logfile>
"""
import re
import sys

MAX = 60
LOC_RE = re.compile(r"^\s*-->\s+(\S+?):(\d+):(\d+)")
ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
emitted = 0


def esc_msg(v: str) -> str:
    return v.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def esc_prop(v: str) -> str:
    return esc_msg(v).replace(":", "%3A").replace(",", "%2C")


def clean(ln: str) -> str:
    return ANSI_RE.sub("", ln).strip()


def emit(file_, line_, col_, title: str, msg: str, force: bool = False) -> None:
    global emitted
    if emitted >= MAX and not force:
        return
    props = []
    if file_:
        props.append(f"file={esc_prop(file_)}")
    if line_:
        props.append(f"line={line_}")
    if col_:
        props.append(f"col={col_}")
    prop_str = ",".join(props)
    text = esc_msg(f"{title}: {msg}")[:1500]
    if prop_str:
        print(f"::error {prop_str}::{text}")
    else:
        print(f"::error::{text}")
    emitted += 1


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    with open(sys.argv[1], encoding="utf-8", errors="replace") as fh:
        raw_lines = fh.read().splitlines()
    lines = [clean(ln) for ln in raw_lines]
    error_lines = 0
    seen: set = set()
    first_nonempty = next((ln for ln in lines if ln), "")
    for i, ln in enumerate(lines):
        if not ln:
            continue
        low = ln.lower()
        is_error = (
            low.startswith("error")
            or "error[" in low
            or low.startswith("could not compile")
            or low.startswith("build failed")
        )
        is_panic = "panicked at" in ln
        is_test_fail = (ln.startswith("test ") and " FAILED" in ln) or ln.startswith("E2EFAIL")
        if is_error or is_panic or is_test_fail:
            if is_error:
                error_lines += 1
            file_ = line_ = col_ = None
            for j in range(i + 1, min(i + 7, len(lines))):
                m = LOC_RE.match(lines[j])
                if m:
                    file_, line_, col_ = m.group(1), m.group(2), m.group(3)
                    break
            kind = "cargo" if is_error else "test"
            key = (ln.split("  -->")[0][:90], file_, line_)
            if key in seen:
                continue
            seen.add(key)
            msg = ln
            if is_panic and i + 1 < len(lines):
                msg = f"{ln} :: {lines[i + 1][:400]}"
            emit(file_, line_, col_, kind, msg)
    emit(
        None, None, None, "ci-annotate",
        f"heartbeat: {len(lines)} log lines, {error_lines} error lines found. "
        f"first line: {first_nonempty[:200]}",
        force=True,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
