"""Summarize a results.jsonl produced by bench/run.sh.

    python3 bench/report.py bench/results/<stamp>/results.jsonl [--by-task]
"""
import json
import statistics as st
import sys
from collections import defaultdict


def med(xs):
    xs = [x for x in xs if isinstance(x, (int, float))]
    return st.median(xs) if xs else None


def fmt(v, kind):
    if v is None:
        return "-"
    return {"pct": f"{v:.0%}", "s": f"{v / 1000:.1f}s", "usd": f"${v:.4f}", "n": f"{v:.0f}", "k": f"{v / 1000:.1f}k"}[kind]


rows = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
by_task = "--by-task" in sys.argv
groups = defaultdict(list)
for r in rows:
    groups[(r["harness"], r["task"]) if by_task else (r["harness"],)].append(r)

cols = ["group", "runs", "pass", "median wall", "median cost", "cost/pass", "median calls", "median tok in", "median tok out", "reused"]
print("| " + " | ".join(cols) + " |")
print("|" + "---|" * len(cols))
for key in sorted(groups):
    g = groups[key]
    passed = [r for r in g if r["pass"]]
    costs = [r.get("cost_usd") for r in g if isinstance(r.get("cost_usd"), (int, float))]
    cost_per_pass = (sum(costs) / len(passed)) if passed and costs else None
    reused = sum((r.get("extra") or {}).get("reused_calls") or 0 for r in g)
    print("| " + " | ".join([
        "/".join(key), str(len(g)), fmt(len(passed) / len(g), "pct"),
        fmt(med([r["wall_ms"] for r in g]), "s"), fmt(med(costs), "usd"), fmt(cost_per_pass, "usd"),
        fmt(med([r.get("llm_calls") for r in g]), "n"), fmt(med([r.get("tokens_in") for r in g]), "k"),
        fmt(med([r.get("tokens_out") for r in g]), "k"), str(reused),
    ]) + " |")

if any(r["mode"] == "repeat" for r in rows):
    print("\nRepeat mode, by repetition (does anything carry over between runs?):\n")
    print("| harness | rep | pass | median calls | median cost | reused |")
    print("|---|---|---|---|---|---|")
    rep = defaultdict(list)
    for r in rows:
        rep[(r["harness"], r["rep"])].append(r)
    for (h, n), g in sorted(rep.items()):
        print(f"| {h} | {n} | {fmt(sum(r['pass'] for r in g) / len(g), 'pct')} | "
              f"{fmt(med([r.get('llm_calls') for r in g]), 'n')} | {fmt(med([r.get('cost_usd') for r in g]), 'usd')} | "
              f"{sum((r.get('extra') or {}).get('reused_calls') or 0 for r in g)} |")

sources = sorted({r.get("usage_source", "?") for r in rows})
print("\nUsage sources: " + "; ".join(sources))
print("Note: 'calls' is model calls for acos/omp and agent turns for Claude Code; costs are what each tool reports.")
