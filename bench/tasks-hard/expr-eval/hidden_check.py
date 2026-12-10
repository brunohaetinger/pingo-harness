import math
import random
import sys

sys.path.insert(0, ".")
from calc import evaluate  # noqa: E402

fails = []


def same(a, b):
    if type(a) is not type(b):
        return False
    if isinstance(a, float) and math.isnan(a):
        return math.isnan(b)
    return a == b


def expect(expr):
    try:
        want = eval(expr, {"__builtins__": {}})  # the oracle; only the checker may use it
        exc = None
    except ZeroDivisionError:
        want, exc = None, ZeroDivisionError
    try:
        got = evaluate(expr)
        gexc = None
    except ZeroDivisionError:
        got, gexc = None, ZeroDivisionError
    except Exception as e:  # noqa: BLE001
        fails.append(f"{expr!r}: raised {type(e).__name__}: {e}")
        return
    if exc is not gexc or (exc is None and not same(got, want)):
        fails.append(f"{expr!r}: got {got!r} ({gexc}), want {want!r} ({exc})")


def expect_value_error(expr):
    try:
        got = evaluate(expr)
    except ValueError:
        return
    except Exception as e:  # noqa: BLE001
        fails.append(f"{expr!r}: raised {type(e).__name__}, want ValueError")
        return
    fails.append(f"{expr!r}: returned {got!r}, want ValueError")


fixed = ["-2 ** 2", "2 ** -1", "2 ** 3 ** 2", "(-2) ** 2", "--1", "-+-2", "-7 // 2", "-7 % 3", "7 % -3",
         "7.5 // 2", "2 ** -3 ** 2", ".5 + 7.", "1 - - 1", "((1))", "  3*  ( 2 +1 ) ", "0 ** -1", "5 % 0",
         "5 // 0.0", "2 ** 0.5", "-(3)", "10 - 2 - 3", "2 * 3 % 4", "100 // 7 * 7 + 100 % 7", "1/3*3",
         "-3 ** -2", "4 ** .5 ** 2", "8 / 2 / 2", "2 ** 2 ** -1", "-(-(-(1)))", "0.1 + 0.2"]
for e in fixed:
    expect(e)

bad = ["", "   ", "1 +", "* 2", "1 + * 2", "1 2", "(1 + 2", "1 + 2)", ")(", "1.2.3", ".", "2 ^ 3", "abc",
       "1,5", "()", "3 ** ", "1 // / 2", "4 * (2 + )", "1e3", "1 _ 2", "+", "(", "2 *** 3", "--", "1 + (2))"]
for e in bad:
    expect_value_error(e)

rng = random.Random(20261209)


def num():
    r = rng.random()
    if r < 0.6:
        return str(rng.randint(0, 20))
    if r < 0.8:
        return f"{rng.randint(0, 9)}.{rng.randint(0, 99)}"
    return rng.choice([".5", "7.", "0", "1"])


def gen(depth):
    if depth <= 0 or rng.random() < 0.25:
        x = num()
    elif rng.random() < 0.2:
        x = "(" + gen(depth - 1) + ")"
    elif rng.random() < 0.15:
        x = rng.choice(["-", "+", "--", "-+"]) + gen(depth - 1)
    else:
        op = rng.choice(["+", "-", "*", "/", "//", "%", "+", "-", "*", "**"])
        if op == "**":
            # keep powers small and finite
            return f"{rng.choice(['2', '3', '(-2)', '0.5', '1.5'])} ** {rng.choice(['2', '-1', '3', '(1 + 1)', '-2'])}"
        x = f"{gen(depth - 1)} {op} {gen(depth - 1)}"
    sp = rng.choice(["", " ", "  "])
    return sp + x + sp


for _ in range(3000):
    expect(gen(4))

if fails:
    print(f"{len(fails)} failure(s):")
    print("\n".join(fails[:15]))
    sys.exit(1)
print("hidden checks passed")
