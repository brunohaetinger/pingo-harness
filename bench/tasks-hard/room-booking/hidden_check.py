import random
import sys

sys.path.insert(0, ".")
from rooms import BookingError, Calendar  # noqa: E402

fails = []


def check(cond, msg):
    if not cond:
        fails.append(msg)


# 1. adjacency
c = Calendar()
a = c.book("A", 600, 660)
try:
    b = c.book("A", 660, 720)
    c.book("A", 540, 600)
except BookingError as e:
    fails.append(f"back-to-back booking rejected: {e}")
for s, e in [(630, 690), (599, 601), (600, 660), (500, 800)]:
    try:
        c.book("A", s, e)
        fails.append(f"overlapping booking ({s}, {e}) accepted")
    except BookingError:
        pass
for s, e in [(10, 10), (20, 10), (-5, 10), (1400, 1441)]:
    try:
        Calendar().book("A", s, e)
        fails.append(f"invalid interval ({s}, {e}) accepted")
    except BookingError:
        pass

# 2. free slots with out-of-order bookings, clipping to the window
c = Calendar()
c.book("A", 900, 960)
c.book("A", 600, 660)
c.book("B", 700, 800)
c.book("A", 480, 500)
c.book("A", 1000, 1300)
check(c.free_slots("A", 540, 1080) == [(540, 600), (660, 900), (960, 1000)], f"free_slots out of order: {c.free_slots('A', 540, 1080)}")
check(c.free_slots("A", 540, 1080, min_len=61) == [(660, 900)], f"min_len: {c.free_slots('A', 540, 1080, min_len=61)}")
check(c.free_slots("A", 610, 650) == [], f"inside a booking: {c.free_slots('A', 610, 650)}")
check(c.free_slots("C", 0, 100) == [(0, 100)], "empty room")

# 3. cancel / ids
c = Calendar()
i1 = c.book("A", 60, 120, "one")
i2 = c.book("A", 120, 180, "two")
i3 = c.book("A", 180, 240, "three")
c.cancel(i1)
check(c.get(i2)["title"] == "two" and c.get(i3)["title"] == "three", "cancel removed the wrong booking")
i4 = c.book("A", 0, 30, "four")
check(len({i1, i2, i3, i4}) == 4, f"booking id reused: {i1, i2, i3, i4}")
c.cancel(i3)
check(c.get(i2)["title"] == "two" and c.get(i4)["title"] == "four", "second cancel removed the wrong booking")
for gone in (i1, i3):
    try:
        c.get(gone)
        fails.append(f"cancelled booking {gone} still visible")
    except KeyError:
        pass
try:
    c.cancel(i1)
    fails.append("double cancel did not raise KeyError")
except KeyError:
    pass
check(c.free_slots("A", 0, 240) == [(30, 120), (180, 240)], f"free slots after cancel: {c.free_slots('A', 0, 240)}")

# randomized model check
rng = random.Random(7)
for trial in range(300):
    c, live = Calendar(), {}
    for _ in range(40):
        if live and rng.random() < 0.3:
            k = rng.choice(list(live))
            c.cancel(k)
            del live[k]
            continue
        room = rng.choice("AB")
        s = rng.randrange(0, 1400, 10)
        e = s + rng.randrange(10, 120, 10)
        ok = e <= 1440 and all(not (r == room and s < be and bs < e) for r, bs, be in live.values())
        try:
            k = c.book(room, s, e)
            if not ok:
                fails.append(f"trial {trial}: accepted overlapping {room} {s}-{e}")
                break
            if k in live:
                fails.append(f"trial {trial}: duplicate id {k}")
                break
            live[k] = (room, s, e)
        except BookingError:
            if ok:
                fails.append(f"trial {trial}: rejected free {room} {s}-{e}")
                break
    for k, (room, s, e) in live.items():
        g = c.get(k)
        if (g["room"], g["start"], g["end"]) != (room, s, e):
            fails.append(f"trial {trial}: get({k}) wrong")
            break
    busy = sorted((s, e) for r, s, e in live.values() if r == "A")
    want, cur = [], 300
    for s, e in busy:
        if e <= 300 or s >= 1200:
            continue
        if s > cur:
            want.append((cur, s))
        cur = max(cur, e)
    if cur < 1200:
        want.append((cur, 1200))
    if c.free_slots("A", 300, 1200) != want:
        fails.append(f"trial {trial}: free_slots {c.free_slots('A', 300, 1200)} != {want}")
    if len(fails) > 10:
        break

if fails:
    print(f"{len(fails)} failure(s):")
    print("\n".join(fails[:15]))
    sys.exit(1)
print("hidden checks passed")
