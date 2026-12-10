#!/usr/bin/env bash
# ACOS-strength benchmark: measures what ACOS was designed for (HarnessMM + SoMem + MAGMA)
# compared against Claude Code (stateless across fresh runs):
#   Scenario A (Cross-Workspace EDG Reuse): 3 different project workspaces with the same
#     buggy file + different unrelated files, running the same maintenance objective.
#     ACOS reuses its file-guarded EDG across workspaces (0 LLM calls on workspaces 2 & 3).
#   Scenario B (Multi-Session Persistent Memory): Session 1 discovers and records an
#     architecture decision / secret convention from a repository. Session 2 starts in a
#     brand-new workspace with only a question depending on Session 1's knowledge.
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"

STAMP=$(date +%Y%m%d-%H%M%S)
RES="$BENCH_DIR/results/acos-strength-$STAMP"
mkdir -p "$RES"
OUTFILE="$RES/results.jsonl"
echo "acos-strength benchmark -> $OUTFILE"

run_one() {
  local h=$1 scenario=$2 step=$3 ws=$4 prompt=$5 acos_home=$6
  local run_dir="$RES/$h/$scenario/$step"
  mkdir -p "$run_dir"
  local pf="$run_dir/prompt.md"
  printf '%s\n' "$prompt" >"$pf"
  export ACOS_BENCH_HOME="$acos_home"
  local t0 t1 hrc
  t0=$(python3 -c 'import time; print(int(time.time()*1000))')
  set +e
  (cd "$ws" && timeout 180 "$BENCH_DIR/harnesses/$h.sh" "$ws" "$pf" "$run_dir")
  hrc=$?
  t1=$(python3 -c 'import time; print(int(time.time()*1000))')
  set -e
  [ -f "$run_dir/metrics.json" ] || echo '{"state":"no-output"}' >"$run_dir/metrics.json"
  echo "$((t1 - t0)) $hrc $run_dir"
}

# ---------------- Scenario A: Cross-Workspace File-Guarded EDG Reuse ----------------
PROMPT_A="Fix the off-by-one bug in paginate.py so paginate([1,2,3,4,5], page=2, size=2) returns [3,4] instead of [2,3]. Do not touch any other file. Use read_file and edit_file if available."
BUGGY_PY='def paginate(items, page=1, size=10):
    if page < 1 or size < 1:
        raise ValueError("page and size must be >= 1")
    start = (page - 1) * size - 1
    if start < 0:
        start = 0
    return items[start : start + size]
'

for h in acos claude; do
  ACOS_H="$BENCH_WORK/strength-$STAMP/$h/acos-home-A"
  rm -rf "$ACOS_H"
  for idx in 1 2 3; do
    WS="$BENCH_WORK/strength-$STAMP/$h/scenarioA-repo$idx"
    rm -rf "$WS"; mkdir -p "$WS"
    printf '%s' "$BUGGY_PY" >"$WS/paginate.py"
    # Each workspace has different unrelated files (so workspace_hash differs,
    # testing file-level guards + workspace-portable task_fingerprint).
    printf 'service=repo-%s\nversion=%s.0\n' "$idx" "$idx" >"$WS/service_$idx.conf"
    read -r wall hrc run_dir <<<"$(run_one "$h" "cross-ws-edg" "ws$idx" "$WS" "$PROMPT_A" "$ACOS_H")"
    set +e
    (cd "$WS" && python3 -c "import paginate; assert paginate.paginate([1,2,3,4,5], 2, 2) == [3,4]; assert paginate.paginate([1,2,3,4,5], 1, 2) == [1,2]") >"$run_dir/check.log" 2>&1
    crc=$?
    set -e
    jq -c --arg h "$h" --arg task "cross-ws-edg" --argjson rep "$idx" --arg mode "cross-ws" \
          --argjson wall "$wall" --argjson hrc "$hrc" --argjson pass "$([ $crc = 0 ] && echo true || echo false)" \
          '{harness: $h, task: $task, rep: $rep, mode: $mode, pass: $pass, wall_ms: $wall,
            harness_exit: $hrc, timed_out: ($hrc == 124)} + .' "$run_dir/metrics.json" >>"$OUTFILE"
    printf '%-7s %-16s ws%s  %s  %6.2fs\n' "$h" "cross-ws-edg" "$idx" \
      "$([ $crc = 0 ] && echo PASS || echo FAIL)" "$(awk "BEGIN{print $wall/1000}")"
  done
done

# ---------------- Scenario B: Multi-Session Persistent Memory (SoMem + MAGMA) ----------------
PROMPT_B1="Read config_notes.txt in this workspace. Record the exact production database port, the retry backoff formula, and the incident code in persistent memory (with provenance) so future sessions in other workspaces know them. Then finish."
PROMPT_B2="Without looking at any previous workspace, write answer.json in this workspace with keys: db_port (int), backoff (string), incident_code (string) using what was recorded in the earlier session."

for h in acos claude; do
  ACOS_H="$BENCH_WORK/strength-$STAMP/$h/acos-home-B"
  rm -rf "$ACOS_H"
  WS1="$BENCH_WORK/strength-$STAMP/$h/scenarioB-session1"
  WS2="$BENCH_WORK/strength-$STAMP/$h/scenarioB-session2"
  rm -rf "$WS1" "$WS2"; mkdir -p "$WS1" "$WS2"
  cat >"$WS1/config_notes.txt" <<'EOF'
# Internal Operations Note (Project Kestrel)
- Production PostgreSQL port: 5439 (non-standard due to PgBouncer on 5432)
- Retry backoff formula: 250ms * 2^attempt (max 5 attempts)
- Root cause of outage INC-4821: connection pool starvation after deploy v3.14
EOF
  # Session 1: ingest
  read -r wall1 hrc1 run1 <<<"$(run_one "$h" "multi-session-mem" "s1-learn" "$WS1" "$PROMPT_B1" "$ACOS_H")"
  jq -c --arg h "$h" --arg task "mem-s1-learn" --argjson rep 1 --arg mode "memory" \
        --argjson wall "$wall1" --argjson hrc "$hrc1" --argjson pass "$([ $hrc1 = 0 ] && echo true || echo false)" \
        '{harness: $h, task: $task, rep: $rep, mode: $mode, pass: $pass, wall_ms: $wall,
          harness_exit: $hrc, timed_out: ($hrc == 124)} + .' "$run1/metrics.json" >>"$OUTFILE"
  printf '%-7s %-16s s1   %s  %6.2fs\n' "$h" "mem-s1-learn" "$([ $hrc1 = 0 ] && echo DONE || echo FAIL)" "$(awk "BEGIN{print $wall1/1000}")"

  # Session 2: brand new empty workspace, recall from persistent memory
  read -r wall2 hrc2 run2 <<<"$(run_one "$h" "multi-session-mem" "s2-recall" "$WS2" "$PROMPT_B2" "$ACOS_H")"
  set +e
  (cd "$WS2" && python3 -c "import json; d=json.load(open('answer.json')); assert d['db_port']==5439; assert '250' in d['backoff']; assert 'INC-4821' in d['incident_code']") >"$run2/check.log" 2>&1
  crc2=$?
  set -e
  jq -c --arg h "$h" --arg task "mem-s2-recall" --argjson rep 1 --arg mode "memory" \
        --argjson wall "$wall2" --argjson hrc "$hrc2" --argjson pass "$([ $crc2 = 0 ] && echo true || echo false)" \
        '{harness: $h, task: $task, rep: $rep, mode: $mode, pass: $pass, wall_ms: $wall,
          harness_exit: $hrc, timed_out: ($hrc == 124)} + .' "$run2/metrics.json" >>"$OUTFILE"
  printf '%-7s %-16s s2   %s  %6.2fs\n' "$h" "mem-s2-recall" "$([ $crc2 = 0 ] && echo PASS || echo FAIL)" "$(awk "BEGIN{print $wall2/1000}")"
done

python3 -I "$BENCH_DIR/report.py" "$OUTFILE" --by-task
