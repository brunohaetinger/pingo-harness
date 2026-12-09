from billing.money import compute_total


def invoice_total(lines):
    return compute_total([(l["qty"], l["price"]) for l in lines], tax_rate=0.1)
