"""Command line: python3 -m todo [--file PATH] {add,list,done} ..."""
import argparse
import sys

from . import model, store


def build_parser():
    p = argparse.ArgumentParser(prog="todo")
    p.add_argument("--file", default="todo.json")
    sub = p.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("add")
    a.add_argument("text")
    sub.add_parser("list")
    d = sub.add_parser("done")
    d.add_argument("id", type=int)
    return p


def main(argv=None, out=sys.stdout, err=sys.stderr):
    args = build_parser().parse_args(argv)
    try:
        data = store.load(args.file)
    except store.StoreError as e:
        print(f"error: {e}", file=err)
        return 3
    if args.cmd == "add":
        item = model.add(data, args.text)
        store.save(args.file, data)
        print(f"added #{item['id']}", file=out)
    elif args.cmd == "list":
        for item in model.ordered(data):
            print(model.render(item), file=out)
    elif args.cmd == "done":
        item = model.find(data, args.id)
        if item is None:
            print(f"error: no item {args.id}", file=err)
            return 1
        item["done"] = True
        store.save(args.file, data)
        print(f"done #{item['id']}", file=out)
    return 0
