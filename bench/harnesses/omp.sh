#!/usr/bin/env bash
# Contract: omp.sh <workspace> <prompt_file> <out_dir>  (cwd = workspace)
set -uo pipefail
WS=$1 PROMPT=$2 OUT=$3
args=(-p --mode json --no-session --cwd "$WS" --model "$OMP_MODEL" --approval-mode yolo)
[ -n "${OMP_PROFILE:-}" ] && args+=(--profile "$OMP_PROFILE")
omp "${args[@]}" "$(cat "$PROMPT")" </dev/null >"$OUT/raw.jsonl" 2>"$OUT/stderr.log"
rc=$?
python3 -I "$(dirname "$0")/../lib/parse_usage.py" "$OUT/raw.jsonl" >"$OUT/metrics.json" \
  || echo '{"state":"no-output"}' >"$OUT/metrics.json"
exit $rc
