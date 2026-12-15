#!/usr/bin/env bash
# Load archive self-test settings from a file and run the harness.
# Values are not printed.
#
# Usage: scripts/archive-selftest.sh /path/to/env-file
#
# The file is KEY=value lines. Blank lines and lines starting with # are
# ignored. A leading "export " is accepted. Only ALBUMEN_TEST_* names are
# exported, so other secrets in a root-only file stay out of the test process.
# The file is not executed.
#
#   ALBUMEN_TEST_SMB_PATH=/mnt/albumen
#   ALBUMEN_TEST_S3_ENDPOINT=http://192.0.2.10:9000
#   ALBUMEN_TEST_S3_BUCKET=albumen-test
#   ALBUMEN_TEST_S3_ACCESS_KEY=...
#   ALBUMEN_TEST_S3_SECRET_KEY=...
#   ALBUMEN_TEST_S3_REGION=us-east-1
#   ALBUMEN_TEST_LARGE=1
#
# Each run writes under albumen-selftest/<ISO 8601 basic timestamp>/ and
# leaves that prefix in place. ALBUMEN_TEST_LARGE=1 adds a 1 GiB stream.
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: scripts/archive-selftest.sh /path/to/env-file" >&2
  exit 2
fi

env_file=$1
if [[ ! -f "$env_file" || ! -r "$env_file" ]]; then
  echo "env file is missing or not readable" >&2
  exit 2
fi

unset ALBUMEN_TEST_SMB_PATH \
  ALBUMEN_TEST_S3_ENDPOINT \
  ALBUMEN_TEST_S3_BUCKET \
  ALBUMEN_TEST_S3_ACCESS_KEY \
  ALBUMEN_TEST_S3_SECRET_KEY \
  ALBUMEN_TEST_S3_REGION \
  ALBUMEN_TEST_LARGE || true

line_no=0
while IFS= read -r line || [[ -n "$line" ]]; do
  line_no=$((line_no + 1))
  line=${line%$'\r'}
  case "$line" in
    '' | \#*) continue ;;
  esac
  if [[ "$line" == export\ * ]]; then
    line=${line#export }
  fi
  if [[ "$line" != *=* ]]; then
    echo "env file line ${line_no} is not KEY=value" >&2
    exit 2
  fi
  key=${line%%=*}
  value=${line#*=}
  if [[ ! "$key" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
    echo "env file line ${line_no} has an invalid name" >&2
    exit 2
  fi
  if [[ "$key" != ALBUMEN_TEST_* ]]; then
    continue
  fi
  case "$value" in
    \"*\") value=${value:1:-1} ;;
    \'*\') value=${value:1:-1} ;;
  esac
  printf -v "$key" '%s' "$value"
  export "$key"
done <"$env_file"

have_smb=0
have_s3=0
if [[ -n "${ALBUMEN_TEST_SMB_PATH:-}" ]]; then
  have_smb=1
fi

s3_names=(
  ALBUMEN_TEST_S3_ENDPOINT
  ALBUMEN_TEST_S3_BUCKET
  ALBUMEN_TEST_S3_ACCESS_KEY
  ALBUMEN_TEST_S3_SECRET_KEY
)
s3_set=0
s3_missing=()
for name in "${s3_names[@]}"; do
  if [[ -n "${!name:-}" ]]; then
    s3_set=1
  else
    s3_missing+=("$name")
  fi
done
if [[ "$s3_set" -eq 1 && ${#s3_missing[@]} -gt 0 ]]; then
  echo "S3 settings are incomplete. Missing: ${s3_missing[*]}" >&2
  exit 2
fi
if [[ "$s3_set" -eq 1 ]]; then
  have_s3=1
fi
if [[ "$have_smb" -eq 0 && "$have_s3" -eq 0 ]]; then
  echo "Set ALBUMEN_TEST_SMB_PATH or the ALBUMEN_TEST_S3_* settings in the env file" >&2
  exit 2
fi

if [[ "$have_smb" -eq 1 ]]; then
  echo "archive self-test: filesystem destination configured"
else
  echo "archive self-test: filesystem destination not configured"
fi
if [[ "$have_s3" -eq 1 ]]; then
  echo "archive self-test: S3 destination configured"
else
  echo "archive self-test: S3 destination not configured"
fi
if [[ "${ALBUMEN_TEST_LARGE:-}" == 1 ]]; then
  echo "archive self-test: 1 GiB stream included"
fi

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
log=$(mktemp)
trap 'rm -f "$log"' EXIT

set +e
cargo test -p albumen-ingest --locked --test archive_selftest -- --test-threads=1 --nocapture 2>&1 |
  tee "$log"
status=${PIPESTATUS[0]}
set -e

passed=$(grep -c '^result: passed' "$log" || true)
need=$((have_smb + have_s3))
if [[ "$status" -ne 0 || "$passed" -lt "$need" ]]; then
  echo "archive self-test summary: ${passed} destination report(s) passed, cargo status ${status}" >&2
  exit 1
fi
echo "archive self-test summary: ${passed} destination report(s) passed"
