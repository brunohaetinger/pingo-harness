import unittest

from rooms import BookingError, Calendar


class TestRooms(unittest.TestCase):
    def test_book_and_get(self):
        c = Calendar()
        i = c.book("A", 600, 660, "standup")
        self.assertEqual(c.get(i)["title"], "standup")

    def test_overlap_rejected(self):
        c = Calendar()
        c.book("A", 600, 660)
        with self.assertRaises(BookingError):
            c.book("A", 630, 700)
        c.book("B", 630, 700)  # other room is fine

    def test_free_slots_simple(self):
        c = Calendar()
        c.book("A", 600, 660)
        self.assertEqual(c.free_slots("A", 540, 720), [(540, 600), (660, 720)])


if __name__ == "__main__":
    unittest.main()
