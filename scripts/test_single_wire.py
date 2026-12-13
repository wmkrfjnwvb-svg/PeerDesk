"""按发布时片数核对实际发包，不能用离线到达先后代替真实解码。"""
import unittest
from single_wire import classify, measure


class TestSingleWire(unittest.TestCase):
    def test_late_is_distinct_from_lost(self):
        self.assertEqual(classify(40, 30), "parity_first")
        self.assertEqual(classify(None, 30), "parity_only")
        self.assertEqual(classify(None, None), "neither")
        self.assertEqual(classify(20, 20), "tie")
        self.assertEqual(classify(30, None), "original_only")

    def test_declared_two_fragments_are_not_a_single(self):
        packet = dict(kind="original", seq="4", wire_bytes="199")
        row = measure([packet], {4: 1}, 2, 1)
        self.assertEqual(row["single"], "multi")
        self.assertEqual(row["wire"], 199)

    def test_unsent_parity_cannot_be_counted_as_lost(self):
        packet = dict(kind="original", seq="4", wire_bytes="199")
        self.assertEqual(measure([packet], {4: 1}, 1, 1)["single"], "unfinished")
        self.assertEqual(measure([packet], {4: 1}, 1, 0)["single"], "unprotected")

    def test_repeat_is_charged_but_not_used_as_an_original(self):
        fragments = [
            dict(kind="original",seq="4",wire_bytes="199"),
            dict(kind="rtx",seq="7",wire_bytes="199"),
            dict(kind="parity",seq="6",wire_bytes="205"),
        ]
        row = measure(fragments, {7: 1, 6: 2}, 1, 1)
        self.assertEqual(row["single"], "parity_only")
        self.assertEqual(row["wire"], 603)
