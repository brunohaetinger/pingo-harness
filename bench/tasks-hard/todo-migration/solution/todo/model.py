"""Item operations."""
import re
from datetime import date

from . import store

PRIORITIES = {"high": 0, "normal": 1, "low": 2}


class InvalidValue(Exception):
    pass


def check_priority(p):
    if p not in PRIORITIES:
        raise InvalidValue(f"invalid priority '{p}' (use low, normal or high)")
    return p


def check_due(d):
    if d is None:
        return None
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", d):
        raise InvalidValue(f"invalid date '{d}' (use YYYY-MM-DD)")
    try:
        date.fromisoformat(d)
    except ValueError:
        raise InvalidValue(f"invalid date '{d}'") from None
    return d


def add(data, text, priority="normal", due=None):
    item = {"id": store.next_id(data), "text": text, "done": False,
            "priority": check_priority(priority), "due": check_due(due)}
    data["items"].append(item)
    return item


def find(data, item_id):
    for item in data["items"]:
        if item["id"] == item_id:
            return item
    return None


def ordered(data):
    return sorted(
        data["items"],
        key=lambda i: (i["done"], PRIORITIES[i["priority"]], i["due"] is None, i["due"] or "", i["id"]),
    )


def render(item):
    line = f"[{'x' if item['done'] else ' '}] #{item['id']} ({item['priority']}) {item['text']}"
    return line + (f" due {item['due']}" if item["due"] else "")
