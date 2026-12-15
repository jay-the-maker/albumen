#!/usr/bin/env bash
# Run the archive self-test in CI.
#
# S3 uses a MinIO container. The filesystem part mounts a Samba container
# when that mount succeeds. When the mount is unavailable, the same writer
# runs against a local directory and this script says so. The harness writes
# under a new prefix and leaves those objects in place. Cleanup stops the
# throwaway containers after the test.
set -euo pipefail

CI_ACCESS=albumen
CI_SECRET=albumen-ci-not-a-secret
MINIO_NAME=albumen-selftest-minio
SAMBA_NAME=albumen-selftest-samba
MINIO_IMAGE=minio/minio:RELEASE.2025-09-07T16-13-09Z
SAMBA_IMAGE=dperson/samba:latest

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
work=$(mktemp -d)
SMB_PATH=""
SMB_NOTE=""
SMB_FAIL_REASON=""
MOUNT_POINT=""

redact() {
  local line
  while IFS= read -r line || [[ -n "$line" ]]; do
    printf '%s\n' "${line//${CI_SECRET}/<redacted>}"
  done
}

cleanup() {
  if [[ -n "$MOUNT_POINT" ]]; then
    sudo umount "$MOUNT_POINT" >/dev/null 2>&1 || true
  fi
  if command -v docker >/dev/null 2>&1; then
    docker rm -f "$MINIO_NAME" "$SAMBA_NAME" >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

if ! command -v docker >/dev/null 2>&1; then
  echo "docker is required to start the MinIO container" >&2
  exit 1
fi

umask 077
minio_env="$work/minio.env"
cat >"$minio_env" <<EOF
MINIO_ROOT_USER=${CI_ACCESS}
MINIO_ROOT_PASSWORD=${CI_SECRET}
EOF
chmod 600 "$minio_env"

docker rm -f "$MINIO_NAME" >/dev/null 2>&1 || true
docker run -d --name "$MINIO_NAME" \
  --env-file "$minio_env" \
  -p 127.0.0.1:9000:9000 \
  "$MINIO_IMAGE" \
  server /data --console-address ":9001" \
  >"$work/minio-id" 2>"$work/minio-run.err"

ready=0
for _ in $(seq 1 60); do
  if curl -sf "http://127.0.0.1:9000/minio/health/live" >/dev/null; then
    ready=1
    break
  fi
  if ! docker inspect -f '{{.State.Running}}' "$MINIO_NAME" 2>/dev/null | grep -qx true; then
    echo "MinIO container stopped before it was healthy" >&2
    docker logs "$MINIO_NAME" 2>&1 | redact | tail -n 40 >&2 || true
    exit 1
  fi
  sleep 0.5
done
if [[ "$ready" -ne 1 ]]; then
  echo "MinIO container did not become healthy" >&2
  docker logs "$MINIO_NAME" 2>&1 | redact | tail -n 40 >&2 || true
  exit 1
fi

mount_samba() {
  local share
  share=$(mktemp -d)
  docker rm -f "$SAMBA_NAME" >/dev/null 2>&1 || true
  if ! docker run -d --name "$SAMBA_NAME" \
    -p 127.0.0.1:4455:445 \
    -v "$share:/share" \
    "$SAMBA_IMAGE" \
    -p \
    -u "${CI_ACCESS};${CI_SECRET}" \
    -s "albumen;/share;yes;no;no;${CI_ACCESS};;${CI_ACCESS}" \
    >"$work/samba-id" 2>"$work/samba-run.err"; then
    SMB_FAIL_REASON=$(redact <"$work/samba-run.err" | tail -n 1)
    return 1
  fi

  local up=0
  for _ in $(seq 1 30); do
    if docker inspect -f '{{.State.Running}}' "$SAMBA_NAME" 2>/dev/null | grep -qx true \
      && bash -c 'echo >/dev/tcp/127.0.0.1/4455' 2>/dev/null; then
      up=1
      break
    fi
    sleep 1
  done
  if [[ "$up" -ne 1 ]]; then
    SMB_FAIL_REASON="Samba container did not accept connections"
    docker logs "$SAMBA_NAME" 2>&1 | redact | tail -n 20 >&2 || true
    return 1
  fi

  if ! command -v mount.cifs >/dev/null 2>&1; then
    if ! sudo apt-get update -qq || ! sudo apt-get install -y -qq cifs-utils; then
      SMB_FAIL_REASON="cifs-utils is not installed"
      return 1
    fi
  fi

  MOUNT_POINT=$(mktemp -d)
  local cred="$work/cifs.cred"
  printf 'username=%s\npassword=%s\n' "$CI_ACCESS" "$CI_SECRET" >"$cred"
  chmod 600 "$cred"
  local mounted=0
  for _ in $(seq 1 15); do
    if sudo mount -t cifs //127.0.0.1/albumen "$MOUNT_POINT" \
      -o "credentials=${cred},port=4455,vers=3.0,uid=$(id -u),gid=$(id -g)" \
      >"$work/mount.out" 2>"$work/mount.err"; then
      mounted=1
      break
    fi
    sleep 1
  done
  if [[ "$mounted" -ne 1 ]]; then
    SMB_FAIL_REASON=$(redact <"$work/mount.err" | tail -n 1)
    sudo umount "$MOUNT_POINT" >/dev/null 2>&1 || true
    MOUNT_POINT=""
    return 1
  fi
  if ! touch "$MOUNT_POINT/albumen-selftest-probe"; then
    SMB_FAIL_REASON="mounted share is not writable"
    return 1
  fi
  SMB_PATH=$MOUNT_POINT
  return 0
}

if mount_samba; then
  SMB_NOTE="filesystem destination: mounted Samba share"
else
  SMB_PATH=$(mktemp -d)
  SMB_NOTE="filesystem destination: local directory because the Samba mount was not available"
fi

echo "$SMB_NOTE"
if [[ -n "$SMB_FAIL_REASON" ]]; then
  echo "Samba mount note: $SMB_FAIL_REASON"
fi
echo "filesystem destination path: $SMB_PATH"
echo "S3 destination: MinIO container at 127.0.0.1:9000 bucket albumen-test"

export ALBUMEN_TEST_SMB_PATH="$SMB_PATH"
export ALBUMEN_TEST_S3_ENDPOINT="http://127.0.0.1:9000"
export ALBUMEN_TEST_S3_BUCKET="albumen-test"
export ALBUMEN_TEST_S3_ACCESS_KEY="$CI_ACCESS"
export ALBUMEN_TEST_S3_SECRET_KEY="$CI_SECRET"
export ALBUMEN_TEST_S3_REGION="us-east-1"
unset ALBUMEN_TEST_LARGE || true

log=$(mktemp)
set +e
cargo test -p albumen-ingest --locked --test archive_selftest -- --test-threads=1 --nocapture 2>&1 |
  tee "$log"
status=${PIPESTATUS[0]}
set -e
rm -f "$log"

if [[ "$status" -ne 0 ]]; then
  echo "archive self-test summary: cargo status ${status}" >&2
  exit "$status"
fi
echo "archive self-test summary: filesystem and S3 reports passed"
