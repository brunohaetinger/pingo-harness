Implement `evaluate(expr: str)` in calc.py. It must return exactly what Python itself would compute for the
same arithmetic expression, but without using Python to evaluate it.

Supported syntax:
- numbers: digits with an optional decimal part (`42`, `3.14`, `.5`, `7.`); integers stay `int`, anything with a
  decimal point is a `float`, and results follow Python's arithmetic exactly (e.g. `7 // 2 == 3`, `7 / 2 == 3.5`,
  `-7 // 2 == -4`, `-7 % 3 == 2`, `2 ** -1 == 0.5`);
- binary operators `+ - * / // % **` with Python's precedence and associativity (`**` is right-associative and
  binds tighter than a unary minus on its left: `-2 ** 2 == -4`, while `2 ** -1` is allowed);
- unary `+` and `-`, which may be chained (`--1 == 1`, `-+-2 == 2`);
- parentheses and arbitrary whitespace between tokens.

Errors:
- division or modulo by zero (including `0 ** -1`) raises `ZeroDivisionError`, as Python does;
- anything else that is not a valid expression raises `ValueError`: empty input, unbalanced parentheses, a
  missing operand (`1 +`, `* 2`, `1 + * 2`), two numbers in a row (`1 2`), malformed numbers (`1.2.3`, `.`),
  and any other character (letters, `^`, `,`, ...).

Do not use `eval`, `exec`, `compile` or the `ast` module.
