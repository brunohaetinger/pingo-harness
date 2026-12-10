"""Arithmetic expression evaluator: recursive descent over Python's grammar.

expr   := term (('+'|'-') term)*
term   := factor (('*'|'/'|'//'|'%') factor)*
factor := ('+'|'-') factor | power
power  := atom ['**' factor]
atom   := NUMBER | '(' expr ')'
"""
import re

_TOKEN = re.compile(r"\s*(?:(\d+\.\d*|\.\d+|\d+)|(\*\*|//|[-+*/%()]))")


def _tokenize(s):
    pos, out = 0, []
    s = s.rstrip()
    while pos < len(s):
        m = _TOKEN.match(s, pos)
        if not m:
            raise ValueError(f"unexpected character at {pos}")
        num, op = m.groups()
        if num is not None:
            nxt = m.end()
            if nxt < len(s) and (s[nxt] == "." or s[nxt].isdigit()):
                raise ValueError("malformed number")
            out.append(("num", float(num) if "." in num else int(num)))
        else:
            out.append(("op", op))
        pos = m.end()
    return out


def evaluate(expr: str):
    toks = _tokenize(expr)
    i = 0

    def peek():
        return toks[i] if i < len(toks) else (None, None)

    def take(op=None):
        nonlocal i
        t = peek()
        if t[0] is None or (op is not None and t != ("op", op)):
            raise ValueError("unexpected end or token")
        i += 1
        return t

    def parse_expr():
        v = parse_term()
        while peek() in (("op", "+"), ("op", "-")):
            op = take()[1]
            r = parse_term()
            v = v + r if op == "+" else v - r
        return v

    def parse_term():
        v = parse_factor()
        while peek() in (("op", "*"), ("op", "/"), ("op", "//"), ("op", "%")):
            op = take()[1]
            r = parse_factor()
            if op == "*":
                v = v * r
            elif op == "/":
                v = v / r
            elif op == "//":
                v = v // r
            else:
                v = v % r
        return v

    def parse_factor():
        if peek() in (("op", "+"), ("op", "-")):
            op = take()[1]
            v = parse_factor()
            return +v if op == "+" else -v
        return parse_power()

    def parse_power():
        base = parse_atom()
        if peek() == ("op", "**"):
            take()
            return base ** parse_factor()
        return base

    def parse_atom():
        kind, val = peek()
        if kind == "num":
            take()
            return val
        if (kind, val) == ("op", "("):
            take()
            v = parse_expr()
            take(")")
            return v
        raise ValueError("expected a number or '('")

    if not toks:
        raise ValueError("empty expression")
    result = parse_expr()
    if i != len(toks):
        raise ValueError("unexpected trailing input")
    return result
