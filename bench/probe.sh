#!/usr/bin/env bash
# Spend a few cents to verify each harness adapter end to end (CLI flags, auth,
# model id, usage parsing) on a trivial task before a full run.
#   bench/probe.sh [acos,claude,omp]
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
IFS=, read -ra HS <<<"${1:-acos,claude,omp}"
[ -x "$ACOS_BIN" ] || (cd "$REPO_DIR" && cargo build --release -q)
P=$(mktemp -d); printf 'Create a file named hello.txt containing exactly: hi\n' >"$P/prompt.md"
for h in "${HS[@]}"; do
  OUT="$P/$h"; WS="$OUT/ws"; mkdir -p "$WS"; export ACOS_BENCH_HOME="$OUT/acos-home"
  (cd "$WS" && timeout 180 "$BENCH_DIR/harnesses/$h.sh" "$WS" "$P/prompt.md" "$OUT"); rc=$?
  echo "== $h: exit=$rc file=$( [ "$(cat "$WS/hello.txt" 2>/dev/null | tr -d '[:space:]')" = hi ] && echo ok || echo MISSING)"
  jq -c . "$OUT/metrics.json" 2>/dev/null || echo "   no metrics; see $OUT/stderr.log"
done
echo "raw outputs kept in $P"
