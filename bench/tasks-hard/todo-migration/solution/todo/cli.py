"""Command line: python3 -m todo [--file PATH] {add,list,done,edit} ..."""
import argparse
import sys

from . import model, store


def build_parser():
    p = argparse.ArgumentParser(prog="todo")
    p.add_argument("--file", default="todo.json")
    sub = p.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("add")
    a.add_argument("text")
    a.add_argument("--priority", default="normal")
    a.add_argument("--due")
    sub.add_parser("list")
    d = sub.add_parser("done")
    d.add_argument("id", type=int)
    e = sub.add_parser("edit")
    e.add_argument("id", type=int)
    e.add_argument("--text")
    e.add_argument("--priority")
    e.add_argument("--due")
    return p


def main(argv=None, out=sys.stdout, err=sys.stderr):
    args = build_parser().parse_args(argv)
    try:
        data = store.load(args.file)
    except store.StoreError as e:
        print(f"error: {e}", file=err)
        return 3
    try:
        if args.cmd == "add":
            item = model.add(data, args.text, args.priority, args.due)
            store.save(args.file, data)
            print(f"added #{item['id']}", file=out)
        elif args.cmd == "list":
            for item in model.ordered(data):
                print(model.render(item), file=out)
        elif args.cmd in ("done", "edit"):
            item = model.find(data, args.id)
            if item is None:
                print(f"error: no item {args.id}", file=err)
                return 1
            if args.cmd == "done":
                item["done"] = True
                store.save(args.file, data)
                print(f"done #{item['id']}", file=out)
            else:
                new = dict(item)
                if args.text is not None:
                    new["text"] = args.text
                if args.priority is not None:
                    new["priority"] = model.check_priority(args.priority)
                if args.due is not None:
                    new["due"] = None if args.due == "none" else model.check_due(args.due)
                item.update(new)
                store.save(args.file, data)
                print(f"edited #{item['id']}", file=out)
    except model.InvalidValue as e:
        print(f"error: {e}", file=err)
        return 2
    return 0
