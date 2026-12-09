#!/usr/bin/env bash
# Sanity-check every task without calling any model: the checker must FAIL on the
# initial files and PASS once the reference solution is applied.
set -uo pipefail
BENCH_DIR="$(cd "$(dirname "$0")" && pwd)"
ok=0
for TD in "$BENCH_DIR"/tasks/*/; do
  TD=${TD%/}; name=$(basename "$TD"); tmp=$(mktemp -d)
  cp -a "$TD/setup/." "$tmp/"
  (cd "$tmp" && TASK_DIR="$TD" bash "$TD/check.sh") >/dev/null 2>&1 && { echo "BAD  $name: check passes on unsolved setup"; ok=1; }
  cp -a "$TD/solution/." "$tmp/"
  if (cd "$tmp" && TASK_DIR="$TD" bash "$TD/check.sh") >"$tmp/.log" 2>&1; then echo "ok   $name"
  else echo "BAD  $name: check fails on reference solution"; sed 's/^/     /' "$tmp/.log"; ok=1; fi
  rm -rf "$tmp"
done
exit $ok
