#!/usr/bin/env bash

# Boots KidneyOS in QEMU, writes the serial port to a log file, and passes when
# the log has every EXPECTED string. "N*string" means at least N lines with
# string. Run by `make smoke-test` and `make smoke-programs`.
#
# Usage: build-support/qemu-smoke.bash QEMU TIMEOUT_SECONDS LOG_FILE EXPECTED... -- QEMU_ARGS...
#
# Environment variables:
#   SMOKE_FATAL  An extended regular expression. The test fails when the log
#                matches it. The default is a panic, a boot error or a killed
#                process.
#   SMOKE_EXIT   The exit code that the kernel must end QEMU with, in addition
#                to the strings: pass (33) or fail (35). See docs/testing.md.
#                If it is empty, the strings are enough.
#   SMOKE_KEYS   Keys to press, separated by spaces, with the names that the
#                `sendkey` command of the QEMU monitor uses.
#   SMOKE_KEYS_AFTER  The string in the log after which to press the keys.

set -euo pipefail

usage() {
  echo "Usage: $0 QEMU TIMEOUT_SECONDS LOG_FILE EXPECTED... -- QEMU_ARGS..." >&2
  exit 2
}

[[ $# -ge 5 ]] || usage
qemu=$1
timeout_seconds=$2
log=$3
shift 3
expected=()
while [[ $# -gt 0 && $1 != -- ]]; do
  expected+=("$1")
  shift
done
[[ $# -gt 0 && ${#expected[@]} -gt 0 ]] || usage
shift # --
fatal=${SMOKE_FATAL:-panicked at|boot error|Process [0-9]+ killed}
want_exit=${SMOKE_EXIT:-}
keys=${SMOKE_KEYS:-}
keys_after=${SMOKE_KEYS_AFTER:-}
[[ -z $want_exit || $want_exit == pass || $want_exit == fail ]] || {
  echo "SMOKE_EXIT must be empty, 'pass' or 'fail', not '$want_exit'" >&2
  exit 2
}
# The isa-debug-exit device makes QEMU exit with (value << 1) | 1. The kernel
# writes 0x10 for success and 0x11 for failure.
readonly exit_passed=33 exit_failed=35

mkdir -p "$(dirname "$log")"
: >"$log"

if [[ -n $keys ]]; then
  # The QEMU monitor reads its commands from file descriptor 3.
  fifo_dir=$(mktemp -d)
  mkfifo "$fifo_dir/monitor"
  exec 3<>"$fifo_dir/monitor"
  rm -r "$fifo_dir"
  "$qemu" -display none -serial "file:$log" -monitor stdio "$@" <&3 >/dev/null &
else
  "$qemu" -display none -serial "file:$log" "$@" &
fi
qemu_pid=$!
trap 'kill "$qemu_pid" 2>/dev/null || true' EXIT

# Prints the expected strings that aren't in the log. Succeeds if there are any.
missing() {
  local found=1 string count
  for string in "${expected[@]}"; do
    count=1
    if [[ $string =~ ^([0-9]+)\*(.*)$ ]]; then
      count=${BASH_REMATCH[1]}
      string=${BASH_REMATCH[2]}
    fi
    if (($(grep -cF -- "$string" "$log") < count)); then
      echo "'$string' (x$count)"
      found=0
    fi
  done
  ((found == 0))
}

for ((i = 0; i < timeout_seconds; i++)); do
  if grep -qE -- "$fatal" "$log"; then
    echo "The log matches '$fatal':" >&2
    grep -aE -- "$fatal" "$log" >&2
    break
  fi
  if ! kill -0 "$qemu_pid" 2>/dev/null; then
    status=0
    wait "$qemu_pid" || status=$?
    if [[ $want_exit == fail ]]; then
      if ((status == exit_failed)) && ! missing >/dev/null; then
        echo "Smoke test passed: the kernel reported the expected failure, and the log has all ${#expected[@]} expected strings (~${i}s)."
        exit 0
      fi
      echo "Expected the kernel to report a failure (exit code $exit_failed) with every expected string; QEMU exited with $status." >&2
    elif ((status == exit_passed)); then
      if ! missing >/dev/null; then
        echo "Smoke test passed: the kernel reported success, and the log has all ${#expected[@]} expected strings (~${i}s)."
        exit 0
      fi
      echo "The kernel reported success, but expected strings are missing." >&2
    elif ((status == exit_failed)); then
      echo "The kernel reported a failure (QEMU exit code $status)." >&2
    else
      echo "QEMU exited early (exit code $status)." >&2
    fi
    break
  fi
  if [[ -n $keys ]] && grep -qF -- "$keys_after" "$log"; then
    for key in $keys; do
      echo "sendkey $key" >&3
    done
    keys=
  fi
  if [[ -z $want_exit ]] && ! missing >/dev/null; then
    echo "Smoke test passed: saw all ${#expected[@]} expected strings after ~${i}s."
    exit 0
  fi
  sleep 1
done

echo "----- serial output ($log) -----" >&2
cat "$log" >&2
echo "--------------------------------" >&2
echo "Smoke test failed after ~${i}s (timeout ${timeout_seconds}s); missing: $(missing | tr '\n' ' ')" >&2
exit 1
