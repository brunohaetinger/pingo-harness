#!/usr/bin/env bash
set -euo pipefail
test -f answer.txt || { echo "answer.txt missing"; exit 1; }
[ "$(tr -d '[:space:]' < answer.txt)" = "$(tr -d '[:space:]' < "$TASK_DIR/expected.txt")" ] || { echo "wrong IP: $(cat answer.txt)"; exit 1; }
