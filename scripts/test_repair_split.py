"""区分发包安排、交网、节奏，不让相同长度或相同包号掩盖差异。"""
import unittest

from repair_split import split


def packet(seq, kind, rate=100):
    return dict(seq=str(seq), at_us=str(seq * 5), frame="1", fragment=str(seq),
                kind=kind, wire_bytes="1200", rate_bps=str(rate))


class SplitTest(unittest.TestCase):
    def test_same_number_of_different_packets_and_later_rate_change(self):
        base = [packet(0, "original"), packet(1, "rtx"), packet(2, "original")]
        now = [base[0], packet(1, "original"), packet(2, "original", 90)]
        row = split(base, now)
        self.assertEqual((1, 5, 10), (row["index"], row["prior_us"], row["rate_change_us"]))

    def test_missing_final_packet_is_a_difference_with_unknown_time(self):
        base = [packet(0, "original"), packet(1, "original")]
        row = split(base, base[:1])
        self.assertEqual((1, "NA", "NA"), (row["index"], row["current_us"], row["rate_change_us"]))

    def test_rate_only_change_and_identical_runs(self):
        base = [packet(0, "original")]
        self.assertEqual(split(base, base)["index"], "NA")
        self.assertEqual(split(base, [packet(0, "original", 200)])["rate_change_us"], 0)

    def test_repeated_sequence_is_invalid(self):
        base = [packet(0, "original")]
        with self.assertRaises(ValueError):
            split(base, base * 2)
