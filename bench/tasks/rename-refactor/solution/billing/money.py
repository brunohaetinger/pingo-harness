def compute_total(items, tax_rate=0.0):
    """Total of (quantity, unit_price) pairs, with optional tax."""
    subtotal = sum(q * p for q, p in items)
    return round(subtotal * (1 + tax_rate), 2)
