def slugify(text: str, max_len: int = 50) -> str:
    """Turn arbitrary text into a URL slug.

    Rules, applied in order:
    1. Accented Latin letters become their ASCII base letter ("Ação" -> "Acao");
       other non-ASCII characters are dropped.
    2. Lowercase everything.
    3. Every run of characters that are not [a-z0-9] becomes a single "-".
    4. Leading and trailing "-" are removed.
    5. If longer than max_len, cut to max_len characters and then remove any
       trailing "-" again.
    An input with no usable characters returns "".
    """
    raise NotImplementedError
