#!/usr/bin/env bash
set -euo pipefail
cmp -s test_rooms.py "$TASK_DIR/setup/test_rooms.py" || { echo "test_rooms.py was modified"; exit 1; }
python3 -m unittest -q test_rooms 2>&1
python3 "$TASK_DIR/hidden_check.py"
