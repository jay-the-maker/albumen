#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# One lock for every Albumen job that builds, tests, archives or installs on this Mac.
# Jobs wait their turn in a queue instead of failing or colliding.
#
#   scripts/mac-lock.sh <command> [args...]   run the command while holding the lock
#   scripts/mac-lock.sh --status             show the holder and who is waiting
#   source scripts/mac-lock.sh; albumen_mac_lock "<job name>"
#                                            take the lock for the rest of this shell
#
# The lock is a kernel lock (flock) on
# ${ALBUMEN_MAC_LOCK:-$HOME/albumen/runs/.mac-job.lock}, held by a small helper
# for as long as the job's shell lives, so it is released automatically if the
# job exits or crashes. A job started by a holder (for example an archive script
# that runs the requirements gate) inherits the lock and does not wait for itself.
# ALBUMEN_MAC_LOCK_TIMEOUT=<seconds> bounds the wait (default: wait until free).
# Works with the bash 3.2 that ships with macOS.

_albumen_python() {
  if command -v python3 >/dev/null 2>&1 && python3 -c 'import fcntl' >/dev/null 2>&1; then echo python3
  elif command -v python >/dev/null 2>&1 && python -c 'import fcntl' >/dev/null 2>&1; then echo python
  else return 1
  fi
}

_albumen_lock_file() {
  printf '%s\n' "${ALBUMEN_MAC_LOCK:-$HOME/albumen/runs/.mac-job.lock}"
}

# Hold an exclusive flock on the lock file while the owner shell (pid $2) lives.
# Status ("busy" then "locked") goes to the status file $3, so no pipe is shared
# with child processes. Background servers started by a job may outlive it; they
# do not keep the lock, because the helper watches the owner pid, not a pipe.
_albumen_lock_holder() {
  "$(_albumen_python)" -c '
import fcntl, os, sys, time
path, owner, status = sys.argv[1], int(sys.argv[2]), sys.argv[3]
def say(msg):
    with open(status, "a") as f:
        f.write(msg + "\n")
fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
try:
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
except OSError:
    say("busy")
    fcntl.flock(fd, fcntl.LOCK_EX)
say("locked")
while True:
    try:
        os.kill(owner, 0)
    except OSError:
        break
    time.sleep(1)
' "$1" "$2" "$3"
}

# Exit 0 when another process holds the lock.
_albumen_lock_busy() {
  "$(_albumen_python)" -c '
import fcntl, os, sys
path = sys.argv[1]
if not os.path.exists(path):
    sys.exit(1)
fd = os.open(path, os.O_RDWR)
try:
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
except OSError:
    sys.exit(0)
sys.exit(1)
' "$1"
}

albumen_mac_lock_status() {
  local lock; lock="$(_albumen_lock_file)"
  if _albumen_lock_busy "$lock"; then
    echo "Mac job lock is held: $(cat "$lock.holder" 2>/dev/null || echo 'holder unknown')"
  else
    echo "Mac job lock is free: $lock"
  fi
  local w pid
  for w in "$lock".waiting.*; do
    [[ -e "$w" ]] || continue
    pid="${w##*.}"
    if kill -0 "$pid" 2>/dev/null; then echo "  waiting: $(cat "$w")"; else rm -f "$w"; fi
  done
}

albumen_mac_lock() {
  local job="${1:-job}"
  if [[ "${ALBUMEN_MAC_LOCK_HELD:-0}" == "1" ]]; then
    return 0
  fi
  if ! _albumen_python >/dev/null; then
    echo "Python 3 is required for the Mac job lock." >&2
    return 1
  fi
  local lock; lock="$(_albumen_lock_file)"
  mkdir -p "$(dirname "$lock")"
  # fifo carries the helper's status to this shell. fd 9 is held open by this
  # shell for its whole life; the helper reads it and exits when it closes.
  local status="$lock.status.$$"
  rm -f "$status"
  : > "$status"
  # The owner is this shell. When mac-lock.sh runs a command, the command is a
  # child, so the lock lasts until mac-lock.sh itself exits.
  _albumen_lock_holder "$lock" "$$" "$status" >/dev/null 2>&1 &
  ALBUMEN_MAC_LOCK_HELPER=$!
  disown "$ALBUMEN_MAC_LOCK_HELPER" 2>/dev/null || true
  local timeout="${ALBUMEN_MAC_LOCK_TIMEOUT:-0}" start=$SECONDS announced=0
  while :; do
    if grep -q '^locked$' "$status" 2>/dev/null; then
      break
    fi
    if [[ "$announced" == "0" ]] && grep -q '^busy$' "$status" 2>/dev/null; then
      announced=1
      printf '%s is queued for the Mac job lock, held by %s. Waiting for its turn.\n' "$job" "$(cat "$lock.holder" 2>/dev/null || echo 'another job')"
      printf '%s pid %s since %s\n' "$job" "$$" "$(date '+%Y-%m-%dT%H:%M:%S%z')" > "$lock.waiting.$$"
    fi
    if ! kill -0 "$ALBUMEN_MAC_LOCK_HELPER" 2>/dev/null; then
      rm -f "$lock.waiting.$$" "$status"
      echo "$job could not take the Mac job lock: the lock helper exited." >&2
      return 1
    fi
    if [[ "$timeout" != "0" ]] && (( SECONDS - start >= timeout )); then
      rm -f "$lock.waiting.$$" "$status"
      kill "$ALBUMEN_MAC_LOCK_HELPER" 2>/dev/null
      echo "$job gave up waiting for the Mac job lock after ${timeout}s." >&2
      return 75
    fi
    sleep 1
  done
  rm -f "$lock.waiting.$$" "$status"
  if [[ "$announced" == "1" ]]; then
    echo "$job has the Mac job lock after waiting $(( SECONDS - start ))s."
  fi
  printf '%s pid %s since %s\n' "$job" "$$" "$(date '+%Y-%m-%dT%H:%M:%S%z')" > "$lock.holder"
  export ALBUMEN_MAC_LOCK_HELD=1
  return 0
}

if [[ "${BASH_SOURCE[0]:-}" == "$0" ]]; then
  if [[ "${1:-}" == "--status" ]]; then
    albumen_mac_lock_status
    exit 0
  fi
  if [[ $# -eq 0 || "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    sed -n '3,16p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
  fi
  albumen_mac_lock "$(basename "$1")" || exit $?
  "$@"
  exit $?
fi
