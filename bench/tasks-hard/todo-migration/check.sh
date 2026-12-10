#!/usr/bin/env bash
# The original tests must still pass (run from a pristine copy: agents may add tests to the file).
set -euo pipefail
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/orig"; cp "$TASK_DIR/setup/tests/test_cli.py" "$tmp/orig/test_cli_original.py"
PYTHONPATH="$PWD" python3 -m unittest discover -q -s "$tmp/orig" -p 'test_cli_original.py' 2>&1
python3 "$TASK_DIR/hidden_check.py" "$tmp"
