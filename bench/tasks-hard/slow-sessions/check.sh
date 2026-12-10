#!/usr/bin/env bash
# Identical output to the original (slow) implementation on hidden inputs, and fast on a large one.
set -euo pipefail
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
python3 "$TASK_DIR/hidden_check.py" "$tmp"
