import os
import subprocess
import sys
import time

TASK_DIR = os.environ["TASK_DIR"]
tmp = sys.argv[1]
sys.path.insert(0, TASK_DIR)
from gen import generate  # noqa: E402


def write(path, rows):
    with open(path, "w") as f:
        f.write("user,timestamp,action\n")
        for r in rows:
            f.write(",".join(r) + "\n")


def run(script, path, timeout):
    t = time.perf_counter()
    p = subprocess.run([sys.executable, script, path], capture_output=True, text=True, timeout=timeout)
    return p.stdout, p.returncode, time.perf_counter() - t


# Small hidden inputs, compared with the original implementation.
cases = {
    "boundary": [("a", "2026-03-01T10:00:00+00:00", "x"), ("a", "2026-03-01T10:30:00+00:00", "x"),
                 ("a", "2026-03-01T11:00:01+00:00", "x"), ("b", "2026-03-01T09:00:00+00:00", "x")],
    "offsets": [("a", "2026-03-01T12:00:00+02:00", "x"), ("a", "2026-03-01T10:20:00+00:00", "x"),
                ("a", "2026-03-01T05:45:00-05:00", "x"), ("a", "2026-03-01T19:30:00+09:00", "x")],
    "ties": [("z", "2026-03-01T10:00:00+00:00", "x")] * 3 + [("y", "2026-03-01T10:00:00+00:00", "x")],
}
for i, seed in enumerate([11, 12, 13]):
    cases[f"random{i}"] = generate(1500, seed, users=7)
for name, rows in cases.items():
    path = os.path.join(tmp, f"{name}.csv")
    write(path, rows)
    want, _, _ = run(os.path.join(TASK_DIR, "reference_slow.py"), path, 120)
    got, rc, _ = run("report.py", path, 60)
    if rc != 0 or got != want:
        print(f"output differs on hidden input '{name}'")
        print("want:\n" + want[:600] + "\ngot:\n" + got[:600])
        sys.exit(1)

# Large input: compare against a fast reference and time it.
sys.path.insert(0, os.path.join(TASK_DIR, "solution"))
big = os.path.join(tmp, "big.csv")
write(big, generate(200_000, 99))
want, _, _ = run(os.path.join(TASK_DIR, "solution", "report.py"), big, 120)
try:
    got, rc, secs = run("report.py", big, 20)
except subprocess.TimeoutExpired:
    print("too slow: did not finish 200k events in 20s")
    sys.exit(1)
if rc != 0 or got != want:
    print("output differs on the 200k-event input")
    sys.exit(1)
if secs > 3.0:
    print(f"too slow: {secs:.2f}s for 200k events (limit 3s)")
    sys.exit(1)
print(f"hidden checks passed ({secs:.2f}s for 200k events)")
