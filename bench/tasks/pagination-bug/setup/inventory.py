"""Tiny inventory listing tool.

Usage: python3 inventory.py --page N --size S
"""
import argparse

ITEMS = [f"item-{i:02d}" for i in range(1, 24)]


def page(items, page_no, size):
    """Return the items of 1-indexed page `page_no` with `size` items per page."""
    if page_no < 1 or size < 1:
        raise ValueError("page_no and size must be >= 1")
    start = (page_no - 1) * size
    if page_no > 1:
        start -= 1  # account for the header row
    return items[start:start + size]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--page", type=int, default=1)
    ap.add_argument("--size", type=int, default=5)
    a = ap.parse_args()
    for it in page(ITEMS, a.page, a.size):
        print(it)


if __name__ == "__main__":
    main()
