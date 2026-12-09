from billing.money import calc


def invoice_total(lines):
    return calc([(l["qty"], l["price"]) for l in lines], tax_rate=0.1)
