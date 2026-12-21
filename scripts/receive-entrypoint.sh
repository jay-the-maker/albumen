#!/bin/sh
# Start albumen-receive with the container defaults. Extra arguments are
# passed through, so `docker run IMAGE --help` still prints the CLI help.
set -eu

if [ "$#" -gt 0 ]; then
  exec albumen-receive "$@"
fi

library="${ALBUMEN_LIBRARY:-/library}"
home="${ALBUMEN_HOME:-/data}"
user="${ALBUMEN_RECEIVE_USER:-camera}"
webdav="${ALBUMEN_RECEIVE_WEBDAV:-0.0.0.0:8080}"
password_file="${home}/receive-password"

mkdir -p "$home"

if [ -z "${ALBUMEN_RECEIVE_PASSWORD:-}" ]; then
  if [ -f "$password_file" ]; then
    ALBUMEN_RECEIVE_PASSWORD="$(cat "$password_file")"
    export ALBUMEN_RECEIVE_PASSWORD
  else
    ALBUMEN_RECEIVE_PASSWORD="$(od -An -tx1 -N 18 /dev/urandom | tr -d ' \n')"
    export ALBUMEN_RECEIVE_PASSWORD
    umask 077
    printf '%s\n' "$ALBUMEN_RECEIVE_PASSWORD" > "$password_file"
    echo "albumen-receive: camera password stored in ${password_file}"
  fi
fi

exec albumen-receive \
  --to "$library" \
  --user "$user" \
  --webdav "$webdav" \
  --apply
