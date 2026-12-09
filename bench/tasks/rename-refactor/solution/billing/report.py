from billing import money


def monthly_report(orders):
    totals = {month: money.compute_total(items) for month, items in orders.items()}
    return {"months": totals, "grand_total": round(sum(totals.values()), 2)}
