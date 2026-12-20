#!/usr/bin/env bash
# Install or remove the Albumen library browser as a systemd service.
# Photo folders are only read. Albumen state stays in the data directory.
set -euo pipefail

PORT=47820
DATA_DIR=/var/lib/albumen
ENV_DIR=/etc/albumen
ENV_FILE="${ENV_DIR}/albumen.env"
UNIT_SRC_NAME=albumen.service
UNIT_DST=/etc/systemd/system/albumen.service
DROPIN_DIR=/etc/systemd/system/albumen.service.d
DROPIN_FILE="${DROPIN_DIR}/library.conf"
BIN_DST=/usr/local/bin/albumen
SERVICE_USER=albumen
SERVICE_GROUP=albumen

usage() {
  cat <<'EOF'
Usage:
  sudo packaging/linux/install-linux.sh --library <path> [--allow-lan]
  sudo packaging/linux/install-linux.sh --uninstall

  --library PATH   Photo folder. Mounted or opened read-only by the service.
  --allow-lan      When ufw is active, allow TCP 47820. Without this flag the
                   installer prints the rule and leaves the firewall unchanged.
  --uninstall      Stop the service and remove the unit, environment file, and
                   installed binary. Photo folders are left as they are.
EOF
}

die() {
  echo "install-linux.sh: $*" >&2
  exit 1
}

need_root() {
  if [[ "$(id -u)" -ne 0 ]]; then
    die "run as root, for example: sudo $0 $*"
  fi
}

script_dir() {
  CDPATH='' cd -- "$(dirname -- "$0")" && pwd
}

repo_root() {
  CDPATH='' cd -- "$(script_dir)/../.." && pwd
}

canonical() {
  local path=$1
  if command -v realpath >/dev/null 2>&1; then
    realpath -m -- "$path"
  else
    python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$path"
  fi
}

path_inside() {
  local parent=$1
  local child=$2
  [[ "$child" == "$parent" || "$child" == "$parent"/* ]]
}

find_binary() {
  local root candidate
  root=$(repo_root)
  if [[ -n "${ALBUMEN_BIN:-}" && -x "${ALBUMEN_BIN}" ]]; then
    printf '%s\n' "$ALBUMEN_BIN"
    return
  fi
  for candidate in \
    "${root}/target/release/albumen" \
    "$(command -v albumen 2>/dev/null || true)" \
    "${HOME:-}/.local/share/albumen/bin/albumen"
  do
    if [[ -n "$candidate" && -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return
    fi
  done
  if [[ -f "${root}/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    echo "install-linux.sh: building albumen" >&2
    (cd "$root" && cargo build --release --locked -p albumen)
    if [[ -x "${root}/target/release/albumen" ]]; then
      printf '%s\n' "${root}/target/release/albumen"
      return
    fi
  fi
  die "could not find an albumen binary; build with cargo build --release --locked -p albumen"
}

ensure_user() {
  if ! getent group "$SERVICE_GROUP" >/dev/null; then
    groupadd --system "$SERVICE_GROUP"
  fi
  if ! getent passwd "$SERVICE_USER" >/dev/null; then
    useradd --system --gid "$SERVICE_GROUP" --home-dir "$DATA_DIR" \
      --shell /usr/sbin/nologin --comment "Albumen library browser" "$SERVICE_USER"
  fi
}

lan_ip() {
  local ip
  ip=$(hostname -I 2>/dev/null | awk '{print $1}')
  if [[ -z "$ip" ]] && command -v ip >/dev/null 2>&1; then
    ip=$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for (i = 1; i <= NF; i++) if ($i == "src") { print $(i + 1); exit }}')
  fi
  printf '%s\n' "${ip:-}"
}

http_code() {
  if command -v curl >/dev/null 2>&1; then
    curl -sS -o /dev/null -w '%{http_code}' --max-time 2 "http://127.0.0.1:${PORT}/" || true
  else
    python3 -c 'import sys,urllib.request
try:
    print(urllib.request.urlopen("http://127.0.0.1:%s/" % sys.argv[1], timeout=2).status)
except Exception:
    print("000")
' "$PORT"
  fi
}

wait_http_200() {
  local waited=0
  local code
  while [[ "$waited" -lt 40 ]]; do
    code=$(http_code)
    if [[ "$code" == "200" ]]; then
      return 0
    fi
    waited=$((waited + 1))
    sleep 1
  done
  die "http://127.0.0.1:${PORT}/ did not return HTTP 200"
}

ufw_active() {
  command -v ufw >/dev/null 2>&1 || return 1
  ufw status 2>/dev/null | grep -q '^Status: active'
}

handle_firewall() {
  local allow_lan=$1
  local rule="ufw allow ${PORT}/tcp"
  if ! ufw_active; then
    return 0
  fi
  if [[ "$allow_lan" -eq 1 ]]; then
    ufw allow "${PORT}/tcp"
    echo "Opened TCP ${PORT} in ufw for the local network."
  else
    echo "ufw is active. To open the library on the local network:"
    echo "  sudo ufw allow Albumen"
    echo "  sudo ${rule}"
    echo "Or rerun this installer with --allow-lan."
  fi
}

write_dropin() {
  local library=$1
  mkdir -p "$DROPIN_DIR"
  cat >"$DROPIN_FILE" <<EOF
[Service]
ReadOnlyPaths="${library}"
ReadWritePaths="${DATA_DIR}"
EOF
}

install_unit() {
  local src
  src="$(script_dir)/${UNIT_SRC_NAME}"
  [[ -f "$src" ]] || die "missing ${src}"
  install -m 0644 "$src" "$UNIT_DST"
}

do_uninstall() {
  need_root --uninstall
  if command -v systemctl >/dev/null 2>&1; then
    systemctl disable --now albumen.service >/dev/null 2>&1 || true
    rm -f "$UNIT_DST" "$DROPIN_FILE"
    rmdir "$DROPIN_DIR" >/dev/null 2>&1 || true
    systemctl daemon-reload >/dev/null 2>&1 || true
  else
    rm -f "$UNIT_DST" "$DROPIN_FILE"
    rmdir "$DROPIN_DIR" >/dev/null 2>&1 || true
  fi
  rm -f "$ENV_FILE"
  rmdir "$ENV_DIR" >/dev/null 2>&1 || true
  rm -f "$BIN_DST"
  echo "Removed the Albumen service, environment file, and ${BIN_DST}."
  echo "Photo folders were left as they are."
  if [[ -d "$DATA_DIR" ]]; then
    echo "Albumen state remains in ${DATA_DIR}."
  fi
}

do_install() {
  local library=$1
  local allow_lan=$2
  local library_real data_real binary unit_src

  need_root --library "$library"
  [[ -n "$library" ]] || die "--library is required"
  [[ -d "$library" ]] || die "library is not a directory: ${library}"

  library_real=$(canonical "$library")
  data_real=$(canonical "$DATA_DIR")
  if path_inside "$library_real" "$data_real"; then
    die "data directory ${data_real} is inside the library ${library_real}"
  fi

  command -v systemctl >/dev/null 2>&1 || die "systemctl is required"
  [[ -d /run/systemd/system ]] || die "systemd is required to install albumen.service"
  unit_src="$(script_dir)/${UNIT_SRC_NAME}"
  [[ -f "$unit_src" ]] || die "missing ${unit_src}"

  binary=$(find_binary)
  ensure_user
  mkdir -p "$DATA_DIR" "$ENV_DIR"
  chown "${SERVICE_USER}:${SERVICE_GROUP}" "$DATA_DIR"
  chmod 0750 "$DATA_DIR"

  install -m 0755 "$binary" "$BIN_DST"
  cat >"$ENV_FILE" <<EOF
ALBUMEN_LIBRARY=${library_real}
ALBUMEN_HOME=${DATA_DIR}
ALBUMEN_BIND=0.0.0.0
ALBUMEN_PORT=${PORT}
EOF
  chmod 0644 "$ENV_FILE"

  install_unit
  write_dropin "$library_real"
  systemctl daemon-reload
  systemctl enable albumen.service
  systemctl restart albumen.service

  wait_http_200
  handle_firewall "$allow_lan"

  local ip url
  ip=$(lan_ip)
  if [[ -n "$ip" ]]; then
    url="http://${ip}:${PORT}/"
  else
    url="http://127.0.0.1:${PORT}/"
  fi
  echo "Albumen is ready: ${url}"
  echo "Library (read-only): ${library_real}"
  echo "Albumen state: ${DATA_DIR}"
}

main() {
  local library=""
  local allow_lan=0
  local uninstall=0

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --library)
        [[ $# -ge 2 ]] || die "--library needs a path"
        library=$2
        shift 2
        ;;
      --allow-lan)
        allow_lan=1
        shift
        ;;
      --uninstall)
        uninstall=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        usage >&2
        die "unknown argument: $1"
        ;;
    esac
  done

  if [[ "$uninstall" -eq 1 ]]; then
    [[ -z "$library" ]] || die "--uninstall does not take --library"
    do_uninstall
    return
  fi

  [[ -n "$library" ]] || {
    usage >&2
    die "--library is required"
  }
  do_install "$library" "$allow_lan"
}

main "$@"
