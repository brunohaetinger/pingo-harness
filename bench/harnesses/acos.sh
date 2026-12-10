#!/usr/bin/env bash
# Contract: acos.sh <workspace> <prompt_file> <out_dir>  (cwd = workspace)
# Writes <out_dir>/metrics.json with: state, llm_calls, tokens_in, tokens_out, cost_usd, extra.
set -uo pipefail
WS=$1 PROMPT=$2 OUT=$3
"$ACOS_BIN" --home "${ACOS_BENCH_HOME:?}" -v run "$(cat "$PROMPT")" --workspace "$WS" \
  --model "$ACOS_MODEL" --llm-calls "${ACOS_LLM_CALLS:-40}" --json </dev/null >"$OUT/raw.json" 2>"$OUT/stderr.log"
rc=$?
jq '{state, llm_calls, tokens_in, tokens_out, cost_usd,
     extra: {reused_calls, tool_calls, tokens_cached, processes, state_detail}, usage_source: "acos --json"}' \
  "$OUT/raw.json" >"$OUT/metrics.json" 2>/dev/null || echo '{"state":"no-output"}' >"$OUT/metrics.json"
exit $rc
