#!/usr/bin/env bash
# Runs in the workspace. Compares against Python on hidden random expressions and error cases.
set -euo pipefail
if grep -nE '(^|[^.[:alnum:]_])(eval|exec|compile|__import__)[[:space:]]*\(|^[[:space:]]*(import|from)[[:space:]]+ast([[:space:]]|$|,)' calc.py; then echo "forbidden construct"; exit 1; fi
python3 -m unittest -q test_calc 2>&1
python3 "$TASK_DIR/hidden_check.py"
