#!/usr/bin/env bash
# Contract: claude.sh <workspace> <prompt_file> <out_dir>  (cwd = workspace)
set -uo pipefail
WS=$1 PROMPT=$2 OUT=$3
args=(-p "$(cat "$PROMPT")" --output-format json --dangerously-skip-permissions
      --no-session-persistence --strict-mcp-config --mcp-config '{"mcpServers":{}}' --disable-slash-commands)
if [ "${CLAUDE_VIA_OPENROUTER:-0}" = 1 ]; then
  # Same provider/billing as the other harnesses. --bare skips hooks, plugins and CLAUDE.md.
  ANTHROPIC_BASE_URL=https://openrouter.ai/api ANTHROPIC_AUTH_TOKEN="$OPENROUTER_API_KEY" ANTHROPIC_API_KEY="" \
    claude "${args[@]}" --bare --model "$CLAUDE_OPENROUTER_MODEL" </dev/null >"$OUT/raw.json" 2>"$OUT/stderr.log"
else
  claude "${args[@]}" --model "$CLAUDE_MODEL" </dev/null >"$OUT/raw.json" 2>"$OUT/stderr.log"
fi
rc=$?
# num_turns counts agent turns, which is close to (not exactly) the number of model calls.
jq '{state: (if .is_error then "error" else "done" end), llm_calls: .num_turns,
     tokens_in: ((.usage.input_tokens//0) + (.usage.cache_read_input_tokens//0) + (.usage.cache_creation_input_tokens//0)),
     tokens_out: (.usage.output_tokens//0), cost_usd: .total_cost_usd,
     extra: {duration_api_ms: .duration_api_ms}, usage_source: "claude json (llm_calls = num_turns)"}' \
  "$OUT/raw.json" >"$OUT/metrics.json" 2>/dev/null || echo '{"state":"no-output"}' >"$OUT/metrics.json"
exit $rc
