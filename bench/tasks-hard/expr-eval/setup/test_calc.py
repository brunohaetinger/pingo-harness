import unittest

from calc import evaluate


class TestCalc(unittest.TestCase):
    def test_basics(self):
        self.assertEqual(evaluate("1 + 2 * 3"), 7)
        self.assertEqual(evaluate("(1 + 2) * 3"), 9)
        self.assertEqual(evaluate("7 / 2"), 3.5)

    def test_errors(self):
        with self.assertRaises(ValueError):
            evaluate("1 +")
        with self.assertRaises(ZeroDivisionError):
            evaluate("1 / 0")


if __name__ == "__main__":
    unittest.main()
