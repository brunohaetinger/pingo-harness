"""Heuristic usage extraction from a JSON / JSON-lines event stream (used for omp).

omp's --mode json schema was not verified when this was written: run bench/probe.sh
once and check that the numbers it reports match what omp shows. The heuristic counts
each distinct assistant message that carries a `usage` object as one model call and
sums its token/cost fields, so cumulative totals are not double counted.
"""
import json
import sys


def objects(path):
    text = open(path, encoding="utf-8", errors="replace").read()
    try:
        yield json.loads(text)
        return
    except json.JSONDecodeError:
        pass
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                continue


def walk(v):
    if isinstance(v, dict):
        yield v
        for x in v.values():
            yield from walk(x)
    elif isinstance(v, list):
        for x in v:
            yield from walk(x)


def num(d, *keys):
    for k in keys:
        x = d.get(k)
        if isinstance(x, (int, float)):
            return x
        if isinstance(x, dict) and isinstance(x.get("total"), (int, float)):
            return x["total"]
    return 0


seen = {}
for obj in objects(sys.argv[1]):
    for d in walk(obj):
        u = d.get("usage")
        if d.get("role") == "assistant" and isinstance(u, dict):
            key = d.get("id") or d.get("responseId") or json.dumps(d, sort_keys=True)[:4000]
            seen[key] = u

tin = sum(num(u, "input", "input_tokens", "prompt_tokens") + num(u, "cacheRead", "cache_read_input_tokens") for u in seen.values())
tout = sum(num(u, "output", "output_tokens", "completion_tokens") for u in seen.values())
cost = sum(num(u, "cost", "cost_usd") for u in seen.values())
print(json.dumps({"state": "done" if seen else "unknown", "llm_calls": len(seen), "tokens_in": tin,
                  "tokens_out": tout, "cost_usd": cost, "extra": {},
                  "usage_source": "heuristic parse of omp --mode json (verify with probe.sh)"}))
