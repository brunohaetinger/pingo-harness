#!/usr/bin/env bash
# Run the benchmark. Results: bench/results/<timestamp>/results.jsonl (+ per-run logs).
#
#   bench/run.sh [-S tasks|tasks-hard] [-H acos,claude,omp] [-t task1,task2] [-n reps] [-m fresh|repeat] [-T timeout_s]
#
# fresh  : every run starts from a new workspace path and (for ACOS) an empty memory.
# repeat : each harness re-runs each task in the SAME workspace path, reset to the
#          initial files, with ACOS memory kept between runs. Measures what carries
#          over between sessions (ACOS: guarded decision reuse + memory).
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"

HARNESSES=acos,claude,omp TASKS="" REPS=3 MODE=fresh TIMEOUT=600 SUITE=tasks
while getopts "S:H:t:n:m:T:" o; do
  case $o in S) SUITE=$OPTARG;; H) HARNESSES=$OPTARG;; t) TASKS=$OPTARG;; n) REPS=$OPTARG;; m) MODE=$OPTARG;; T) TIMEOUT=$OPTARG;; *) exit 2;; esac
done
[ -z "$TASKS" ] && TASKS=$(for d in "$BENCH_DIR/$SUITE"/*/; do [ -f "$d/check.sh" ] && basename "$d"; done | paste -sd, -)
IFS=, read -ra HS <<<"$HARNESSES"; IFS=, read -ra TS <<<"$TASKS"
[[ " ${HS[*]} " == *" acos "* ]] && { [ -x "$ACOS_BIN" ] || (cd "$REPO_DIR" && cargo build --release -q); }

STAMP=$(date +%Y%m%d-%H%M%S)
RES="$BENCH_DIR/results/$STAMP"; mkdir -p "$RES"
OUTFILE="$RES/results.jsonl"
echo "suite=$SUITE mode=$MODE reps=$REPS harnesses=$HARNESSES tasks=$TASKS -> $OUTFILE"

for rep in $(seq 1 "$REPS"); do
  for task in "${TS[@]}"; do
    # Interleave harness order per (rep, task) to spread provider-side drift.
    for h in $(printf '%s\n' "${HS[@]}" | shuf); do
      TD="$BENCH_DIR/$SUITE/$task"
      RUN="$RES/$h/$task/$rep"; mkdir -p "$RUN"
      if [ "$MODE" = repeat ]; then
        WS="$BENCH_WORK/repeat/$h/$task/ws"
        export ACOS_BENCH_HOME="$BENCH_WORK/repeat/$h/acos-home"
      else
        WS="$BENCH_WORK/$STAMP/$h/$task/$rep/ws"
        export ACOS_BENCH_HOME="$RUN/acos-home"
      fi
      rm -rf "$WS"; mkdir -p "$WS"; cp -a "$TD/setup/." "$WS/"
      t0=$(now_ms)
      set +e
      (cd "$WS" && timeout "$TIMEOUT" "$BENCH_DIR/harnesses/$h.sh" "$WS" "$TD/prompt.md" "$RUN")
      hrc=$?
      t1=$(now_ms)
      (cd "$WS" && TASK_DIR="$TD" timeout 120 bash "$TD/check.sh") >"$RUN/check.log" 2>&1
      crc=$?
      set -e
      [ -f "$RUN/metrics.json" ] || echo '{"state":"no-output"}' >"$RUN/metrics.json"
      jq -c --arg h "$h" --arg task "$task" --argjson rep "$rep" --arg mode "$MODE" \
            --argjson wall $((t1 - t0)) --argjson hrc "$hrc" --argjson pass "$([ $crc = 0 ] && echo true || echo false)" \
            '{harness: $h, task: $task, rep: $rep, mode: $mode, pass: $pass, wall_ms: $wall,
              harness_exit: $hrc, timed_out: ($hrc == 124)} + .' "$RUN/metrics.json" >>"$OUTFILE"
      printf '%-7s %-18s rep %s  %s  %6.1fs  exit=%s\n' "$h" "$task" "$rep" \
        "$([ $crc = 0 ] && echo PASS || echo FAIL)" "$(awk "BEGIN{print ($t1-$t0)/1000}")" "$hrc"
    done
  done
done
python3 -I "$BENCH_DIR/report.py" "$OUTFILE"
