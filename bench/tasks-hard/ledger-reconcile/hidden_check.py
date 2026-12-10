import json
import os
import subprocess
import sys

TASK_DIR = os.environ["TASK_DIR"]
tmp = sys.argv[1]
sys.path.insert(0, TASK_DIR)
from gen import generate  # noqa: E402

datasets = {"sample": (open("bank.csv", encoding="utf-8").read(), open("ledger.csv", encoding="utf-8").read())}
for seed in (101, 202, 303):
    datasets[f"hidden{seed}"] = generate(seed, n=60)

for name, (b, l) in datasets.items():
    bp, lp = os.path.join(tmp, f"{name}-bank.csv"), os.path.join(tmp, f"{name}-ledger.csv")
    open(bp, "w", encoding="utf-8").write(b)
    open(lp, "w", encoding="utf-8").write(l)
    want_p, got_p = os.path.join(tmp, f"{name}-want.json"), os.path.join(tmp, f"{name}-got.json")
    subprocess.run([sys.executable, os.path.join(TASK_DIR, "solution", "reconcile.py"), bp, lp, want_p], check=True)
    p = subprocess.run([sys.executable, "reconcile.py", bp, lp, got_p], capture_output=True, text=True, timeout=60)
    if p.returncode != 0:
        print(f"{name}: reconcile.py failed\n{p.stderr[-1500:]}")
        sys.exit(1)
    want = json.load(open(want_p))
    try:
        got = json.load(open(got_p))
    except Exception as e:  # noqa: BLE001
        print(f"{name}: out.json is not valid JSON: {e}")
        sys.exit(1)
    for key in ("totals", "errors", "unmatched_bank", "unmatched_ledger", "matched"):
        if got.get(key) != want[key]:
            print(f"{name}: '{key}' differs\n want: {json.dumps(want[key])[:700]}\n got:  {json.dumps(got.get(key))[:700]}")
            sys.exit(1)
print("hidden checks passed")
