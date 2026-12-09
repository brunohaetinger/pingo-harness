#!/usr/bin/env bash
set -euo pipefail
test -f summary.json || { echo "summary.json missing"; exit 1; }
python3 - "$TASK_DIR" <<'PY'
import json, subprocess, sys
task = sys.argv[1]
exp = json.loads(subprocess.check_output(["python3", f"{task}/expected.py", f"{task}/setup/sales.csv"]))
got = json.load(open("summary.json"))
assert got.get("top_product") == exp["top_product"], ("top_product", got.get("top_product"), exp["top_product"])
assert set(got["regions"]) == set(exp["regions"]), ("regions", sorted(got["regions"]))
for k, v in exp["regions"].items():
    g = got["regions"][k]
    assert int(g["units"]) == v["units"], (k, "units", g, v)
    assert abs(float(g["revenue"]) - v["revenue"]) < 0.011, (k, "revenue", g, v)
PY
