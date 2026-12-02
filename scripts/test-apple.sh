#!/usr/bin/env bash
# Check the resumable library scan. This is the same code the Mac app runs
# through `albumen-mcp --scan-stream`. It does not need Xcode.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
cargo test --locked -p albumen-mcp --test scan_resume
echo "Scan resume passed."
echo "On the Mac, scripts/build-apple.sh then open Albumen, choose a folder, and quit during the scan. Open it again. The folder stays chosen and the walk continues."
