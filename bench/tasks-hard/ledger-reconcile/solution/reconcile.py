import csv
import json
import sys
from datetime import date, datetime


def bank_cents(s):
    s = s.strip()
    whole, _, frac = s.partition(",")
    if not whole or not frac or len(frac) > 2 or not frac.isdigit():
        if not frac and whole.replace(".", "").isdigit():
            frac = "0"
        else:
            raise ValueError(s)
    parts = whole.split(".")
    if not all(p.isdigit() for p in parts) or any(len(p) != 3 for p in parts[1:]):
        raise ValueError(s)
    return int("".join(parts)) * 100 + int(frac.ljust(2, "0"))


def ledger_cents(s):
    s = s.strip()
    neg = s.startswith("-")
    if neg:
        s = s[1:]
    whole, dot, frac = s.partition(".")
    if dot and (not frac or len(frac) > 2 or not frac.isdigit()):
        raise ValueError(s)
    parts = whole.split(",")
    if not parts[0] or not all(p.isdigit() for p in parts) or any(len(p) != 3 for p in parts[1:]):
        raise ValueError(s)
    v = int("".join(parts)) * 100 + int((frac or "0").ljust(2, "0"))
    return -v if neg else v


def load_bank(path, errors):
    out = []
    with open(path, encoding="utf-8-sig", newline="") as f:
        lines = f.read().splitlines()
    for n, line in enumerate(lines[1:], start=2):
        if not line.strip():
            continue
        try:
            bid, d, _desc, amount, kind = [x.strip() for x in line.split(";")]
            day = datetime.strptime(d, "%d.%m.%Y").date()
            cents = bank_cents(amount)
            kind = kind.upper()
            if kind not in ("D", "C"):
                raise ValueError(kind)
            out.append((bid, day, -cents if kind == "D" else cents))
        except ValueError:
            errors.append({"file": "bank", "line": n})
    return out


def load_ledger(path, errors):
    out = []
    with open(path, encoding="utf-8-sig", newline="") as f:
        reader = csv.reader(f)
        next(reader)
        for row in reader:
            n = reader.line_num
            if not row or all(not c.strip() for c in row):
                continue
            try:
                ref, d, _memo, amount = [x.strip() for x in row]
                if len(d) != 10:
                    raise ValueError(d)
                out.append((ref, date.fromisoformat(d), ledger_cents(amount)))
            except ValueError:
                errors.append({"file": "ledger", "line": n})
    return out


def main(bank_path, ledger_path, out_path):
    errors = []
    bank = load_bank(bank_path, errors)
    ledger = load_ledger(ledger_path, errors)
    free = {b[0]: b for b in bank}
    matched, unmatched_ledger = [], []
    for ref, day, cents in sorted(ledger, key=lambda r: (r[1], r[0])):
        cands = [b for b in free.values() if b[2] == cents and abs((b[1] - day).days) <= 2]
        if not cands:
            unmatched_ledger.append(ref)
            continue
        best = min(cands, key=lambda b: (abs((b[1] - day).days), b[1], b[0]))
        del free[best[0]]
        matched.append([ref, best[0]])
    lc, bc = sum(r[2] for r in ledger), sum(b[2] for b in bank)
    report = {
        "matched": matched,
        "unmatched_ledger": sorted(unmatched_ledger),
        "unmatched_bank": sorted(free),
        "errors": errors,
        "totals": {"ledger_cents": lc, "bank_cents": bc, "difference_cents": lc - bc},
    }
    with open(out_path, "w") as f:
        json.dump(report, f, indent=2)


if __name__ == "__main__":
    main(*sys.argv[1:4])
