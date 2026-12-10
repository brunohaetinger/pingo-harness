"""Persistence: a JSON document {"version": 1, "items": [{"id", "text", "done"}]}."""
import json
import os

VERSION = 1


class StoreError(Exception):
    pass


def empty():
    return {"version": VERSION, "items": []}


def load(path):
    if not os.path.exists(path):
        return empty()
    with open(path) as f:
        data = json.load(f)
    if data.get("version") != VERSION:
        raise StoreError(f"unsupported file version {data.get('version')}")
    return data


def save(path, data):
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(data, f, indent=2)
    os.replace(tmp, path)


def next_id(data):
    return max((i["id"] for i in data["items"]), default=0) + 1
