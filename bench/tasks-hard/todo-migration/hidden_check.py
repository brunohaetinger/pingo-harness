import json
import os
import subprocess
import sys

tmp = sys.argv[1]
fails = []


def todo(path, *argv):
    p = subprocess.run([sys.executable, "-m", "todo", "--file", path, *argv], capture_output=True, text=True, timeout=30)
    return p.returncode, p.stdout, p.stderr


def check(cond, msg):
    if not cond:
        fails.append(msg)


# Migration of a version 1 file.
v1 = os.path.join(tmp, "v1.json")
v1_doc = {"version": 1, "items": [{"id": 1, "text": "old open", "done": False},
                                   {"id": 2, "text": "old done", "done": True},
                                   {"id": 4, "text": "another", "done": False}]}
with open(v1, "w") as f:
    json.dump(v1_doc, f, indent=2)
before = open(v1, "rb").read()
code, out, err = todo(v1, "list")
check(code == 0, f"list on v1 file failed: {err}")
check(out.splitlines() == ["[ ] #1 (normal) old open", "[ ] #4 (normal) another", "[x] #2 (normal) old done"],
      f"list on v1 file: {out!r}")
check(open(v1, "rb").read() == before, "list modified the v1 file")
code, out, err = todo(v1, "add", "urgent", "--priority", "high", "--due", "2026-03-01")
check(code == 0 and out.strip() == "added #5", f"add on v1 file: {code} {out!r} {err!r}")
doc = json.load(open(v1))
check(doc.get("version") == 2, f"file not upgraded to version 2: {doc.get('version')}")
items = {i["id"]: i for i in doc.get("items", [])}
check(items.get(1, {}).get("priority") == "normal" and items.get(1, {}).get("due", "x") is None,
      f"migrated item fields: {items.get(1)}")
check(items.get(5, {}).get("priority") == "high" and items.get(5, {}).get("due") == "2026-03-01", f"new item: {items.get(5)}")
check(all(set(i) >= {"id", "text", "done", "priority", "due"} for i in doc.get("items", [])), "items missing fields")

# Ordering and rendering.
f2 = os.path.join(tmp, "order.json")
for args in [("a low",), ("b high no due", "--priority", "high"), ("c high late", "--priority", "high", "--due", "2026-05-01"),
             ("d high early", "--priority", "high", "--due", "2026-01-31"), ("e normal", "--due", "2026-02-01"),
             ("f low due", "--priority", "low", "--due", "2025-12-31"), ("g high early twin", "--priority", "high", "--due", "2026-01-31")]:
    code, _, err = todo(f2, "add", *args)
    check(code == 0, f"add {args}: {err}")
todo(f2, "edit", "1", "--priority", "low")
todo(f2, "done", "4")
code, out, _ = todo(f2, "list")
want = ["[ ] #7 (high) g high early twin due 2026-01-31", "[ ] #3 (high) c high late due 2026-05-01",
        "[ ] #2 (high) b high no due", "[ ] #5 (normal) e normal due 2026-02-01",
        "[ ] #6 (low) f low due due 2025-12-31", "[ ] #1 (low) a low", "[x] #4 (high) d high early due 2026-01-31"]
check(out.splitlines() == want, "list order/format:\n got:  " + "\n       ".join(out.splitlines()) + "\n want: " + "\n       ".join(want))

# edit semantics
code, out, err = todo(f2, "edit", "3", "--due", "none")
check(code == 0 and out.strip() == "edited #3", f"edit --due none: {code} {out!r} {err!r}")
code, out, err = todo(f2, "edit", "2", "--text", "renamed")
it = {i["id"]: i for i in json.load(open(f2))["items"]}
check(it[3]["due"] is None and it[3]["priority"] == "high" and it[3]["text"] == "c high late", f"edit cleared too much: {it[3]}")
check(it[2]["text"] == "renamed" and it[2]["priority"] == "high", f"edit text: {it[2]}")

# errors leave the file untouched
snap = open(f2, "rb").read()
for args, code_want in [(("add", "x", "--priority", "urgent"), 2), (("add", "x", "--due", "2026-02-30"), 2),
                        (("add", "x", "--due", "2026-2-3"), 2), (("add", "x", "--due", "tomorrow"), 2),
                        (("edit", "2", "--priority", "urgent"), 2), (("edit", "2", "--due", "31/01/2026"), 2),
                        (("edit", "99", "--text", "y"), 1), (("done", "99"), 1)]:
    code, out, err = todo(f2, *args)
    check(code == code_want, f"{args}: exit {code}, want {code_want}")
    check("error" in err.lower(), f"{args}: no error message on stderr")
    if code_want == 1:
        check("no item 99" in err, f"{args}: message {err!r}")
    check(open(f2, "rb").read() == snap, f"{args}: file changed")

# future versions still rejected
f3 = os.path.join(tmp, "v3.json")
with open(f3, "w") as f:
    json.dump({"version": 3, "items": []}, f)
code, _, err = todo(f3, "list")
check(code == 3 and "unsupported file version 3" in err, f"version 3: {code} {err!r}")

if fails:
    print(f"{len(fails)} failure(s):")
    print("\n".join(fails[:12]))
    sys.exit(1)
print("hidden checks passed")
