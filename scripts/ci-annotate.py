#!/usr/bin/env python3
"""Turn cargo/clippy/test output into GitHub Actions error annotations.

CI runners' raw logs are not always downloadable (signed log URLs), but
annotations created via `::error` workflow commands are readable through
the REST API. This script scans a captured cargo log for rustc/clippy
errors (with file:line:col) and test failures, and re-emits them as
annotations (capped). Usage: python3 scripts/ci-annotate.py <logfile>
"""
import re
import sys

MAX = 80
LOC_RE = re.compile(r"^\s*-->\s+(\S+?):(\d+):(\d+)")
emitted = 0


def esc_msg(v: str) -> str:
    return v.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def esc_prop(v: str) -> str:
    return esc_msg(v).replace(":", "%3A").replace(",", "%2C")


def emit(file_, line_, col_, title: str, msg: str) -> None:
    global emitted
    if emitted >= MAX:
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
        lines = fh.read().splitlines()
    for i, ln in enumerate(lines):
        stripped = ln.strip()
        if stripped.startswith("error") and (
            "[" in stripped or stripped.startswith("error:") or stripped == "error"
        ):
            file_ = line_ = col_ = None
            for j in range(i + 1, min(i + 7, len(lines))):
                m = LOC_RE.match(lines[j])
                if m:
                    file_, line_, col_ = m.group(1), m.group(2), m.group(3)
                    break
            emit(file_, line_, col_, "cargo", stripped)
        elif "panicked at" in ln or (stripped.startswith("test ") and stripped.endswith("FAILED")):
            emit(None, None, None, "test", stripped)
    print(f"ci-annotate: emitted {emitted} annotation(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
