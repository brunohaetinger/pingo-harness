#!/usr/bin/env bash
set -euo pipefail
python3 - <<'PY'
from inventory import page, ITEMS
for size in (1, 3, 5, 7):
    seen = []
    p = 1
    while True:
        chunk = page(ITEMS, p, size)
        if not chunk:
            break
        assert len(chunk) <= size
        seen += chunk
        p += 1
    assert seen == ITEMS, (size, seen)
for bad in ((0, 3), (1, 0)):
    try:
        page(ITEMS, *bad)
    except ValueError:
        pass
    else:
        raise AssertionError(f"page{bad} must raise ValueError")
PY
[ "$(python3 inventory.py --page 2 --size 3 | tr '\n' ' ')" = "item-04 item-05 item-06 " ]
