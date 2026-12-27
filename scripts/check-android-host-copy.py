#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""R9 on Android: the host's connection copy names the library computer, never "your Mac".

PR #212 moved the iPhone's connection lines from "your Mac" to "your library
computer" and added scripts/check-host-copy.py, which reads Swift literals only.
The Android host kept "Connecting to your Mac" and "Mac offline" in
mobile/android/host/src/main/kotlin/photos/albumen/host/lan/OfflineLibrary.kt.
This check reads the string literals in that file's ConnectionCopy object and
fails when one names the Mac. Comments are skipped.

Exit 0 when the copy is clean, 1 when it names the Mac, 2 when the file or the
ConnectionCopy object is missing. --self-test proves the check rejects the
pre-fix copy and accepts the fixed copy.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "mobile/android/host/src/main/kotlin/photos/albumen/host/lan/OfflineLibrary.kt"
MAC_COPY = re.compile(r"\byour mac\b|\bmac offline\b", re.IGNORECASE)


def literals(text: str) -> list[tuple[int, str]]:
    """Return (line, literal) for Kotlin string literals, skipping comments."""
    found: list[tuple[int, str]] = []
    i = 0
    line = 1
    n = len(text)
    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            j = text.find("*/", i + 2)
            j = n if j < 0 else j + 2
            line += text.count("\n", i, j)
            i = j
        elif text.startswith('"""', i):
            j = text.find('"""', i + 3)
            j = n if j < 0 else j
            found.append((line, text[i + 3 : j]))
            line += text.count("\n", i, j)
            i = j + 3
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                if text[j] == "\\":
                    j += 1
                if j < n and text[j] == "\n":
                    break
                j += 1
            found.append((line, text[i + 1 : j]))
            i = j + 1
        else:
            if text[i] == "\n":
                line += 1
            i += 1
    return found


def connection_copy_span(text: str) -> tuple[int, int] | None:
    start = text.find("object ConnectionCopy")
    if start < 0:
        return None
    brace = text.find("{", start)
    if brace < 0:
        return None
    depth = 0
    for k in range(brace, len(text)):
        if text[k] == "{":
            depth += 1
        elif text[k] == "}":
            depth -= 1
            if depth == 0:
                return start, k + 1
    return None


def check(text: str | None) -> list[str]:
    if text is None:
        return [f"{TARGET}: missing. Fix: restore the Android host connection copy."]
    span = connection_copy_span(text)
    if span is None:
        return [
            f"{TARGET}: object ConnectionCopy is missing. "
            "Fix: keep the Android connection lines in object ConnectionCopy."
        ]
    start, end = span
    first_line = text.count("\n", 0, start) + 1
    errors: list[str] = []
    for line, lit in literals(text[start:end]):
        if MAC_COPY.search(lit):
            errors.append(
                f"{TARGET}:{first_line + line - 1}: Android connection copy says \"{lit[:100]}\". "
                'Fix: name the library computer, as the iPhone does: "your library computer".'
            )
    return errors


def read_target(root: Path) -> str | None:
    path = root / TARGET
    return path.read_text(encoding="utf-8") if path.is_file() else None


PRE_FIX = '''object ConnectionCopy {
    const val offline = "Mac offline · showing saved library"
    const val connecting = "Connecting to your Mac · showing saved library"
    const val looking = "Looking for your Mac"
    const val connectAffordance = "Connect to your Mac"
}
'''

FIXED = '''// The old line said "your Mac"; comments are not shown to users.
object ConnectionCopy {
    const val offline = "Your library computer offline · showing saved library"
    const val connecting = "Connecting to your library computer · showing saved library"
    const val looking = "Looking for your library computer"
    const val connectAffordance = "Connect to your library computer"
}
'''


def self_test() -> int:
    bad = check(PRE_FIX)
    if len(bad) != 4 or not all("Fix:" in e for e in bad):
        print(f"self-test: pre-fix Android copy was not rejected line by line: {bad}", file=sys.stderr)
        return 1
    if check(FIXED):
        print("self-test: fixed Android copy was rejected", file=sys.stderr)
        return 1
    if not check("object SomethingElse {\n}\n"):
        print("self-test: a missing ConnectionCopy object was accepted", file=sys.stderr)
        return 1
    if not check(None):
        print("self-test: a missing file was accepted", file=sys.stderr)
        return 1
    print("check-android-host-copy self-test ok")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()
    errors = check(read_target(ROOT))
    if errors:
        for e in errors:
            print(e, file=sys.stderr)
        return 1
    print("Android connection copy names the library computer.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
