#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""R9: no user-facing Swift string literal in mobile/ says "your Mac".

The library can live on any computer, so phone copy names the paired library
computer or says "your library computer". Test sources are not shown to users
and are skipped. Comments are skipped. Exit 1 and list each offender.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent / "mobile"
NEEDLE = re.compile(r"your mac", re.IGNORECASE)


def literals(text):
    """Yield (line, literal) for Swift string literals, skipping comments."""
    i = 0
    line = 1
    n = len(text)
    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
        elif text.startswith("//", i):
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
            yield line, text[i + 3:j]
            line += text.count("\n", i, j)
            i = j + 3
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                if text[j] == "\\":
                    j += 1
                if j < n and text[j] == "\n":
                    break
                j += 1
            yield line, text[i + 1:j]
            i = j + 1
        else:
            i += 1


def main():
    offenders = []
    for path in sorted(ROOT.rglob("*.swift")):
        parts = path.relative_to(ROOT).parts
        if ".build" in parts or any("Tests" in part for part in parts):
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for line, lit in literals(text):
            if NEEDLE.search(lit):
                offenders.append(f"{path.relative_to(ROOT.parent)}:{line}: {lit[:120]}")
    if offenders:
        print("User-facing copy says 'your Mac':")
        for o in offenders:
            print("  " + o)
        return 1
    print("No user-facing Swift string literal in mobile/ says 'your Mac'.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
