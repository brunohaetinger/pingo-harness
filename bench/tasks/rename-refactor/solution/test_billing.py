import unittest

from billing.invoice import invoice_total
from billing.money import compute_total
from billing.report import monthly_report


class BillingTest(unittest.TestCase):
    def test_compute_total(self):
        self.assertEqual(compute_total([(2, 1.5), (1, 3)]), 6.0)

    def test_invoice(self):
        self.assertEqual(invoice_total([{"qty": 1, "price": 10}]), 11.0)

    def test_report(self):
        r = monthly_report({"jan": [(1, 2)], "feb": [(3, 1)]})
        self.assertEqual(r["grand_total"], 5.0)


if __name__ == "__main__":
    unittest.main()
