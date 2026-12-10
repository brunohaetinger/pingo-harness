"""Deterministic event-log generator (hidden; also used to build the sample)."""
import random
import sys
from datetime import datetime, timedelta, timezone


def generate(n, seed, users=50):
    rng = random.Random(seed)
    base = datetime(2026, 3, 1, tzinfo=timezone.utc)
    offsets = [timezone(timedelta(hours=h)) for h in (-5, 0, 1, 2, 5, 9)]
    rows = []
    clocks = {f"u{u:03d}": base + timedelta(minutes=rng.randrange(0, 600)) for u in range(users)}
    for _ in range(n):
        u = rng.choice(list(clocks))
        r = rng.random()
        gap = timedelta(seconds=rng.randrange(1, 600)) if r < 0.85 else timedelta(minutes=rng.choice([30, 31, 45, 120, 600]))
        if r > 0.97:
            gap = timedelta(minutes=30)  # exactly on the boundary
        clocks[u] += gap
        tz = rng.choice(offsets)
        rows.append((u, clocks[u].astimezone(tz).isoformat(), rng.choice(["view", "click", "buy", "login"])))
    rng.shuffle(rows)
    return rows


if __name__ == "__main__":
    n, seed, out = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    with open(out, "w") as f:
        f.write("user,timestamp,action\n")
        for r in generate(n, seed):
            f.write(",".join(r) + "\n")
