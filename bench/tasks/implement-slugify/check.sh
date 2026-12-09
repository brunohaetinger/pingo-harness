#!/usr/bin/env bash
set -euo pipefail
python3 - <<'PY'
from text_utils import slugify
cases = {
    ("Hello, World!", 50): "hello-world",
    ("  Ação   Rápida -- já  ", 50): "acao-rapida-ja",
    ("C++ & Rust: 2026 edition", 50): "c-rust-2026-edition",
    ("日本語", 50): "",
    ("---", 50): "",
    ("abc def ghi", 7): "abc-def",
    ("abc def ghi", 8): "abc-def",
    ("Ünïcödé façade", 50): "unicode-facade",
    ("a" * 60, 50): "a" * 50,
}
bad = [(k, slugify(*k), v) for k, v in cases.items() if slugify(*k) != v]
assert not bad, bad
assert slugify("x y") == "x-y"  # default max_len
PY
