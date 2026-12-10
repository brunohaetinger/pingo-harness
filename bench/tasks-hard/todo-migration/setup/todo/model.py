"""Item operations."""
from . import store


def add(data, text):
    item = {"id": store.next_id(data), "text": text, "done": False}
    data["items"].append(item)
    return item


def find(data, item_id):
    for item in data["items"]:
        if item["id"] == item_id:
            return item
    return None


def ordered(data):
    """Open items first, then by id."""
    return sorted(data["items"], key=lambda i: (i["done"], i["id"]))


def render(item):
    return f"[{'x' if item['done'] else ' '}] #{item['id']} {item['text']}"
