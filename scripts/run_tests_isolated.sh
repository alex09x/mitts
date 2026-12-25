#!/usr/bin/env bash
#
# Mitts Build — Rust-first build and package tooling with shared artifact cache
# Copyright (c) 2026 Alexander Panasenko
#
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Runs the Mitts test suite in a clean room.
#
# Every test that builds is expected to use its own cache root; this runner is
# the guard that proves no test reached the default store, which resolves to
# $MITTS_CACHE_DIR, $XDG_CACHE_HOME/mitts or ~/.cache/mitts. It gives the whole
# run a throwaway HOME and XDG_CACHE_HOME, drops inherited MITTS_* variables and
# CMake compiler launchers (compiles behind ccache are not cached: docs/cmake.md),
# asks for colour as CI does (its toolchain action sets CARGO_TERM_COLOR: a test
# that reads diagnostics removes the variable),
# keeps the real Cargo and rustup homes so no sources are re-downloaded, reports
# which stores (if any) still appeared under the throwaway home, and fails if
# anything in the real default store changed during the run.
#
# Every test process gets an empty home of its own as well, through Cargo's `runner` setting
# (not on Windows), and a directory for temporary files in it: a test cannot remove the
# read-only directories of a store, and they stayed in /tmp (#432). A test that leaves something
# in the default store of its home fails and is named at the end: it would read what another
# test, or the user, has there. With `-c` a process is one test, otherwise it is a whole test
# executable.
#
# Usage:
#   scripts/run_tests_isolated.sh [mitts test arguments...]
#   MITTS_TEST_COMMAND=coverage scripts/run_tests_isolated.sh --summary-only
#
# Mitts is the only supported Rust test driver in this repository.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
real_home=${HOME:?HOME must be set}
real_store=${XDG_CACHE_HOME:-$real_home/.cache}/mitts
# On macOS `TMPDIR` ends with a slash. The paths of the tests must not have two in a row.
temporary=${TMPDIR:-/tmp}
sandbox=$(mktemp -d "${temporary%/}/mitts-test-home.XXXXXX")
marker=$sandbox/.started
# Directories of a store may be read-only. Its files can be hard links, so they stay as they are.
remove() {
  rm -rf "$1" 2>/dev/null || {
    find "$1" -type d -exec chmod u+w {} +
    rm -rf "$1"
  }
}
trap 'remove "$sandbox"' EXIT
touch "$marker"
cd "$repo"
mkdir -p "$sandbox/guard"
# The real Cargo, before the guard hides it: only tests/cargo_differential_test.rs runs it,
# as the reference Mitts is compared with (owner decision 2026-11-25, AGENTS.md).
reference_cargo=$(command -v cargo 2>/dev/null || true)
if [ -n "$reference_cargo" ] && command -v cygpath >/dev/null 2>&1; then
  reference_cargo=$(cygpath -w "$reference_cargo")
fi
cat > "$sandbox/guard/cargo" <<'EOF'
#!/bin/sh
echo 'Cargo CLI is forbidden in Mitts test workflows' >&2
exit 126
EOF
chmod 755 "$sandbox/guard/cargo"
if [ "${MITTS_TEST_DRIVER:-mitts}" != mitts ]; then
  echo 'run_tests_isolated: only the Mitts test driver is supported' >&2
  exit 2
fi
isolated=()
if ! command -v cygpath >/dev/null 2>&1; then
  mkdir -p "$sandbox/homes"
  cat > "$sandbox/guard/alone" <<'EOF'
#!/bin/bash
# What the test starts is its own business: a `mitts run` in it has no runner.
unset "$ISOLATED_RUNNER"
home=$(mktemp -d "$ISOLATED_HOMES/XXXXXXXX") && mkdir "$home/tmp" || exit 99
HOME=$home XDG_CACHE_HOME=$home/xdg TMPDIR=$home/tmp "$@"
status=$?
for store in "$home/.cache/mitts" "$home/xdg/mitts"; do
  if [ -e "$store" ]; then
    echo "the default store was used by: $*" | tee -a "$ISOLATED_HOMES/writers" >&2
    [ "$status" -ne 0 ] || status=98
  fi
done
# Directories of a store may be read-only. Its files can be hard links, so they stay as they are.
rm -rf "$home" 2>/dev/null || {
  find "$home" -type d -exec chmod u+w {} +
  rm -rf "$home"
}
exit "$status"
EOF
  chmod 755 "$sandbox/guard/alone"
  host=$("${RUSTC:-rustc}" -vV | sed -n 's/^host: //p')
  runner=CARGO_TARGET_$(printf '%s' "$host" | tr 'a-z.-' 'A-Z__')_RUNNER
  isolated=("$runner=$sandbox/guard/alone" "ISOLATED_RUNNER=$runner" "ISOLATED_HOMES=$sandbox/homes")
fi
lock_before=$(python3 -c 'import hashlib; print(hashlib.sha256(open("Cargo.lock","rb").read()).hexdigest())')
command=("${MITTS_CI_BIN:-mitts}" "${MITTS_TEST_COMMAND:-test}" --workspace --cache-dir "${MITTS_CI_CACHE_DIR:-$repo/target/mitts-ci-cache}")

drop=()
while IFS='=' read -r name _; do
  case $name in MITTS_* | CMAKE_C_COMPILER_LAUNCHER | CMAKE_CXX_COMPILER_LAUNCHER) drop+=("-u" "$name") ;; esac
done < <(env)

cd "$repo"
status=0
# Windows (Git Bash): the profile directory is the fallback home of Windows programs and must
# be the sandbox too, as a native path.
profile=$sandbox
if command -v cygpath >/dev/null 2>&1; then
  profile=$(cygpath -w "$sandbox")
fi
env ${drop[@]+"${drop[@]}"} \
  HOME="$sandbox" \
  USERPROFILE="$profile" \
  XDG_CACHE_HOME="$sandbox/xdg" \
  CARGO_HOME="${CARGO_HOME:-$real_home/.cargo}" \
  RUSTUP_HOME="${RUSTUP_HOME:-$real_home/.rustup}" \
  REFERENCE_CARGO="$reference_cargo" \
  PATH="$sandbox/guard:$PATH" CARGO="${MITTS_CI_BIN:-mitts}" \
  CARGO_TERM_COLOR=always \
  RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= \
  CARGO_BUILD_RUSTC_WRAPPER= CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER= \
  ${isolated[@]+"${isolated[@]}"} \
  "${command[@]}" "$@" || status=$?
lock_after=$(python3 -c 'import hashlib; print(hashlib.sha256(open("Cargo.lock","rb").read()).hexdigest())')
if [ "$lock_before" != "$lock_after" ]; then
  echo 'run_tests_isolated: FAIL: Mitts changed Cargo.lock' >&2
  status=1
fi

if [ -s "$sandbox/homes/writers" ]; then
  echo 'run_tests_isolated: FAIL: these used the default store instead of one of their own:' >&2
  sort -u "$sandbox/homes/writers" | sed 's/^/  /' >&2
  [ "$status" -ne 0 ] || status=1
fi

# Entries of the sandbox store are those of the driver; they are informational, the sandbox is
# discarded on exit.
used=()
for d in "$sandbox/.cache/mitts" "$sandbox/xdg/mitts"; do
  [ -d "$d" ] || continue
  for e in "$d"/*; do [ -e "$e" ] && used+=("${d#"$sandbox"/}/${e##*/}"); done
done
if [ ${#used[@]} -gt 0 ]; then
  echo "run_tests_isolated: suite used the sandbox store: ${used[*]}"
fi

# The real default store must be untouched: nothing in its first two levels
# may be newer than the marker written before the run.
changed=()
if [ -d "$real_store" ]; then
  for e in "$real_store" "$real_store"/* "$real_store"/*/*; do
    [ -e "$e" ] && [ "$e" -nt "$marker" ] && changed+=("$e")
  done
fi
if [ ${#changed[@]} -gt 0 ]; then
  echo "run_tests_isolated: FAIL: the real store $real_store changed during the run:" >&2
  printf '  %s\n' "${changed[@]}" >&2
  exit 1
fi
echo "run_tests_isolated: real store $real_store untouched"
exit "$status"
