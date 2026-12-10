"""Persistence: {"version": 2, "items": [{"id", "text", "done", "priority", "due"}]}.
Version 1 files (no priority/due) are migrated on load and written back as version 2."""
import json
import os

VERSION = 2


class StoreError(Exception):
    pass


def empty():
    return {"version": VERSION, "items": []}


def load(path):
    if not os.path.exists(path):
        return empty()
    with open(path) as f:
        data = json.load(f)
    version = data.get("version")
    if version == 1:
        for item in data["items"]:
            item.setdefault("priority", "normal")
            item.setdefault("due", None)
        data["version"] = VERSION
    elif version != VERSION:
        raise StoreError(f"unsupported file version {version}")
    return data


def save(path, data):
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(data, f, indent=2)
    os.replace(tmp, path)


def next_id(data):
    return max((i["id"] for i in data["items"]), default=0) + 1
