import unittest

from delivery_window import arrivals, explain


def packet(seq, size, kind="original", frame=7):
    return dict(seq=str(seq), wire_bytes=str(size), kind=kind, frame=str(frame))


def measure():
    return dict(id="7", at_us="20000", recv_us="5000", arrived="3",
                sample_bps="3200000", capacity_before_bps="8000000")


class DeliveryWindowTests(unittest.TestCase):
    def test_only_processed_feedback_is_known(self):
        reports = [dict(processed_us=t, arrivals=a) for t, a in [
            ("21000", "3:14000"), ("NA", "4:13500"),
            ("20000", "1:10000|2:NA"), ("17000", "1:10000|5:12000")]]
        self.assertEqual(arrivals(reports, 20000), {"1": 10000, "5": 12000})

    def test_same_tick_originals_and_foreign_bytes_are_distinct(self):
        packets = [packet(1, 1000), packet(2, 1100), packet(3, 900),
                   packet(4, 900, "rtx", 6), packet(5, 1200, "parity", 6),
                   packet(6, 1200, "rtx", 6), packet(7, 700, "original", 8),
                   packet(8, 1200, "rtx", 6)]
        known = dict(zip("12345678", [10000, 10000, 15000, 11000, 15000, 10000, 12500, 15001]))
        result = explain(measure(), packets, known)
        self.assertEqual((result["frame_B"], result["rtx_B"], result["parity_B"]),
                         (2000, 900, 1200))
        self.assertEqual(result["other_original_B"], 700)
        self.assertEqual(result["delivered_bps"], 7680000)

    def test_incomplete_trace_cannot_certify_the_sample(self):
        with self.assertRaises(ValueError):
            explain(measure(), [packet(1, 1200)], {"1": 10000})

    def test_only_repairs_between_originals_support_drain_pacing(self):
        packets = [packet(1, 1200, "parity", 6), packet(2, 1000),
                   packet(3, 1200, "rtx", 6), packet(4, 1100),
                   packet(5, 400, "parity", 7), packet(6, 900),
                   packet(7, 900, "rtx", 6)]
        known = dict(zip("1234567", [10500, 10000, 11500, 11000, 15000, 15000, 14000]))
        result = explain(measure(), packets, known)
        self.assertEqual(result["interleaved_repair_B"], 1600)
        self.assertEqual(result["interleaved_bps"], 5760000)
        self.assertEqual(result["all_B"], 5700)
