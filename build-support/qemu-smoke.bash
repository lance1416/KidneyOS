#!/usr/bin/env bash

# Boots KidneyOS in QEMU without a display, with the serial port written to a
# log file, and succeeds once every EXPECTED string (e.g. the shell prompt)
# shows up in it. An EXPECTED string of the form "N*string" must show up in at
# least N lines. It fails as soon as the log matches the extended regular
# expression SMOKE_FATAL, by default a panic (whose message contains "panicked
# at"), a failure in the x86_64 boot stub or a user program being killed (for a
# fault), none of which get any further.
#
# A test kernel can end QEMU with an exit code through QEMU's isa-debug-exit
# device (see kernel/src/ktest): 33 when it passed, 35 when it failed (a panic
# in a test kernel does this too). With SMOKE_EXIT=pass, the test passes only
# when QEMU exits with 33 and the log has every EXPECTED string; seeing the
# strings alone isn't enough. With SMOKE_EXIT=fail, the test passes only when
# QEMU exits with 35 and the log has every EXPECTED string (for a test whose
# point is that the kernel panics). Without SMOKE_EXIT, the strings are
# enough, and any exit of QEMU fails the test.
#
# Usage: build-support/qemu-smoke.bash QEMU TIMEOUT_SECONDS LOG_FILE EXPECTED... -- QEMU_ARGS...
# Run through `make smoke-test`, which supplies the arguments.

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
[[ -z $want_exit || $want_exit == pass || $want_exit == fail ]] || {
  echo "SMOKE_EXIT must be empty, 'pass' or 'fail', not '$want_exit'" >&2
  exit 2
}
# QEMU exits with (value << 1) | 1 for the value the kernel writes to the
# isa-debug-exit port: 0x10 for success, 0x11 for failure.
readonly exit_passed=33 exit_failed=35

mkdir -p "$(dirname "$log")"
: >"$log"

"$qemu" -display none -serial "file:$log" "$@" &
qemu_pid=$!
trap 'kill "$qemu_pid" 2>/dev/null || true' EXIT

# Prints the expected strings that aren't in the log yet; succeeds if any.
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
