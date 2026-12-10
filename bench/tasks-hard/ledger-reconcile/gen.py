"""Deterministic generator for bank/ledger pairs (hidden; also builds the sample)."""
import random
import sys
from datetime import date, timedelta


def eu(c):  # 123456 -> "1.234,56"
    whole, frac = divmod(c, 100)
    return f"{whole:,}".replace(",", ".") + f",{frac:02d}"


def us(c):  # -123456 -> "-1,234.56" (sometimes shorter forms)
    sign = "-" if c < 0 else ""
    whole, frac = divmod(abs(c), 100)
    r = random.random()
    if frac == 0 and r < 0.3:
        return f"{sign}{whole}"
    if frac % 10 == 0 and r < 0.5:
        return f"{sign}{whole:,}.{frac // 10}"
    return f"{sign}{whole:,}.{frac:02d}"


def generate(seed, n=40):
    rng = random.Random(seed)
    random.seed(seed)
    start = date(2026, 2, 1)
    bank, ledger = [], []
    amounts = [rng.choice([-1, 1]) * rng.choice([999, 1000, 4250, 123456, 50, 100000000, rng.randrange(1, 500000)])
               for _ in range(n)]
    for i, c in enumerate(amounts):
        d = start + timedelta(days=rng.randrange(0, 40))
        r = rng.random()
        ref, bid = f"L{i:04d}", f"B{rng.randrange(0, 10000):04d}-{i}"
        if r < 0.65:  # matched, possibly shifted
            ledger.append([ref, d, c])
            bank.append([bid, d + timedelta(days=rng.choice([0, 0, 1, -1, 2, -2])), c])
        elif r < 0.75:  # near miss: 3 days away
            ledger.append([ref, d, c])
            bank.append([bid, d + timedelta(days=rng.choice([3, -3])), c])
        elif r < 0.85:  # ledger only
            ledger.append([ref, d, c])
        elif r < 0.92:  # bank only
            bank.append([bid, d, c])
        else:  # duplicates competing for the same amount
            ledger.append([ref, d, c])
            ledger.append([ref + "b", d + timedelta(days=1), c])
            bank.append([bid, d + timedelta(days=2), c])
            bank.append([bid + "x", d, c])
    rng.shuffle(bank)
    rng.shuffle(ledger)
    blines = ["﻿id;date;description;amount;type"]
    for bid, d, c in bank:
        kind = ("D" if c < 0 else "C")
        kind = kind.lower() if rng.random() < 0.2 else kind
        sp = " " if rng.random() < 0.3 else ""
        blines.append(f"{bid};{sp}{d.strftime('%d.%m.%Y')};Payment {bid};{sp}{eu(abs(c))}{sp};{kind}")
    for bad in rng.sample(["B9998;31.02.2026;bad date;10,00;D", "B9999;01.02.2026;bad amount;n/a;C",
                           "B9997;01.02.2026;bad type;5,00;X"], 2):
        blines.insert(rng.randrange(1, len(blines)), bad)
    blines.insert(rng.randrange(1, len(blines)), "")
    llines = ["ref,date,memo,amount"]
    for ref, d, c in ledger:
        amt = us(c)
        amt = f'"{amt}"' if "," in amt else amt
        memo = f'"Invoice {ref}, net"' if rng.random() < 0.3 else f"Invoice {ref}"
        llines.append(f"{ref},{d.isoformat()},{memo},{amt}")
    for bad in rng.sample(["L9998,2026-13-01,bad date,10.00", "L9999,2026-02-01,bad amount,abc",
                           "L9997,2026-02-01,empty amount,"], 2):
        llines.insert(rng.randrange(1, len(llines)), bad)
    llines.append("")
    return "\n".join(blines) + "\n", "\n".join(llines) + "\n"


if __name__ == "__main__":
    b, l = generate(int(sys.argv[1]))
    open(sys.argv[2], "w", encoding="utf-8").write(b)
    open(sys.argv[3], "w", encoding="utf-8").write(l)
