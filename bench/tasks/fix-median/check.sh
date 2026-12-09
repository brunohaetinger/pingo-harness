#!/usr/bin/env bash
# Runs in the workspace. $TASK_DIR points at this task (hidden files live there).
set -euo pipefail
cmp -s test_stats.py "$TASK_DIR/setup/test_stats.py" || { echo "test_stats.py was modified"; exit 1; }
python3 -m unittest -q test_stats 2>&1
python3 - <<'PY'
from stats import median
assert median([10, 2, 7, 1]) == 4.5, median([10, 2, 7, 1])
assert median([5]) == 5
assert median([2, 8]) == 5
PY
