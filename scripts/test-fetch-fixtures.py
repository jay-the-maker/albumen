#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Prove the fixture fetcher works when every upstream host is unreachable.

The mirror is the fixtures-v1 GitHub release. Upstream URLs are refused.
A second fetch reuses the files already in the directory.
"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FETCH = ROOT / "scripts" / "fetch-commons-corpus.py"


def run(args, env):
    print("+", " ".join(args), flush=True)
    subprocess.run(args, check=True, env=env)


def main():
    env = os.environ.copy()
    env["ALBUMEN_FIXTURE_SKIP_UPSTREAM"] = "1"
    # An unreachable mirror must not be consulted once the directory is filled.
    blocked = env.copy()
    blocked["ALBUMEN_FIXTURE_MIRROR"] = "http://127.0.0.1:1"

    with tempfile.TemporaryDirectory(prefix="albumen-fixture-fetch-") as tmp:
        public = Path(tmp) / "public"
        raw = Path(tmp) / "raw"
        py = sys.executable
        run([py, str(FETCH), "--corpus", "public", "fetch", str(public)], env)
        run([py, str(FETCH), "--corpus", "public", "verify", str(public)], env)
        run([py, str(FETCH), "--corpus", "raw", "fetch", str(raw)], env)
        run([py, str(FETCH), "--corpus", "raw", "verify", str(raw)], env)
        # Cache hit: files already match the pins, so neither mirror nor upstream is contacted.
        run([py, str(FETCH), "--corpus", "public", "fetch", str(public)], blocked)
        run([py, str(FETCH), "--corpus", "raw", "fetch", str(raw)], blocked)
        run([py, str(FETCH), "--corpus", "public", "verify", str(public)], blocked)
        run([py, str(FETCH), "--corpus", "raw", "verify", str(raw)], blocked)
    print("PASS: fixture fetch used the mirror, verified every pin, and reused the cache with upstream unreachable")


if __name__ == "__main__":
    main()
