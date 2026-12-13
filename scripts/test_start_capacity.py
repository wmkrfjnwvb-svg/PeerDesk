import unittest

from start_capacity import service


class CapacityTest(unittest.TestCase):
    def test_integrates_only_the_overlap_even_at_boundary(self):
        changes = [(0, 1_000_000), (100_000, 2_000_000), (300_000, 8_000_000)]
        self.assertEqual(service(changes, 100_000), 12500)
        self.assertEqual(service(changes, 200_000), 37500)
        self.assertEqual(service(changes, 300_000), 62500)
        self.assertEqual(service(changes, 300_000, 150_000), 37500)
        self.assertEqual(service(changes, 300_000, 310_000), 0)

    def test_fractional_bytes_accumulate_until_the_end(self):
        self.assertEqual(service([(0, 4), (1_000_000, 4)], 2_000_000), 1)

    def test_missing_initial_or_unordered_rate_is_not_silence(self):
        for rows in ([], [(1, 12)], [(0, 2), (50, 7), (40, 12)], [(0, 0)]):
            with self.assertRaises(ValueError):
                service(rows, 100)
