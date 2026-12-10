"""Session report.

Input: CSV with header `user,timestamp,action`; timestamps are ISO 8601 with a UTC offset
(e.g. 2026-03-01T10:00:00+02:00). Rows are in no particular order.

A user's events are grouped into sessions: sorted by time, a new session starts when the gap to the previous
event is strictly greater than 30 minutes. A session's length is the time between its first and last event.
"""
import csv
import statistics
import sys
from datetime import datetime, timedelta

GAP = timedelta(minutes=30)


def load(path):
    with open(path, newline="") as f:
        return [(row["user"], datetime.fromisoformat(row["timestamp"]), row["action"]) for row in csv.DictReader(f)]


def sessions_for(events, user):
    mine = [e for e in events if e[0] == user]
    # selection sort by time
    for i in range(len(mine)):
        k = i
        for j in range(i + 1, len(mine)):
            if mine[j][1] < mine[k][1]:
                k = j
        mine[i], mine[k] = mine[k], mine[i]
    sessions = []
    for e in mine:
        if sessions and e[1] - sessions[-1][-1][1] <= GAP:
            sessions[-1].append(e)
        else:
            sessions.append([e])
    return sessions


def main(path):
    events = load(path)
    users = sorted({e[0] for e in events})
    for user in users:
        sessions = sessions_for(events, user)
        lengths = [(s[-1][1] - s[0][1]).total_seconds() / 60 for s in sessions]
        actions = sum(len(s) for s in sessions)
        print(
            f"{user}: sessions={len(sessions)} events={actions} "
            f"longest={max(lengths):.1f}min median={statistics.median(lengths):.1f}min"
        )


if __name__ == "__main__":
    main(sys.argv[1])
