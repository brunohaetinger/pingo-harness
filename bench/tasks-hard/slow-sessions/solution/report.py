"""Session report (see the module docstring of the original for the definition)."""
import csv
import statistics
import sys
from collections import defaultdict
from datetime import datetime, timedelta

GAP = timedelta(minutes=30)


def main(path):
    by_user = defaultdict(list)
    with open(path, newline="") as f:
        for row in csv.DictReader(f):
            by_user[row["user"]].append(datetime.fromisoformat(row["timestamp"]))
    for user in sorted(by_user):
        times = sorted(by_user[user])
        lengths, start, prev = [], times[0], times[0]
        for t in times[1:]:
            if t - prev > GAP:
                lengths.append((prev - start).total_seconds() / 60)
                start = t
            prev = t
        lengths.append((prev - start).total_seconds() / 60)
        print(
            f"{user}: sessions={len(lengths)} events={len(times)} "
            f"longest={max(lengths):.1f}min median={statistics.median(lengths):.1f}min"
        )


if __name__ == "__main__":
    main(sys.argv[1])
