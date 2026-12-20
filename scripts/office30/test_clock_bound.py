"""Checks for frozen timing and visibility accounting."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import clock_bound as b  # noqa: E402


def trace(changes, shown):
    return b.c.Trace({}, changes, [("Dragging", 0, 2_000_000)], set(changes), shown)


def frame(fid, cap, end):
    return dict(frame_id=fid, captured_us=cap, encoded_us=end)


class ClockBound(unittest.TestCase):
    def test_keeps_full_post_encode_delay_and_serial_decode(self):
        original = trace([0, 20_000], [(170_000, 0, 1, 40), (180_000, 40_000, 2, 40)])
        frames = [frame(1, 0, 5000), frame(2, 40_000, 45_000)]
        early, zero = b.earliest(original, frames, 4000)
        self.assertFalse(zero)
        self.assertEqual([x[0] for x in early.shown], [170_000, 174_000])
        # Without contention, all 135 ms after encoding are retained.
        alone, _ = b.earliest(original._replace(shown=original.shown[1:]), frames, 4000)
        self.assertEqual(alone.shown[0][0], 160_000)

    def test_unshown_frame_occupies_encoder(self):
        original = trace([0, 10_000], [(60_000, 50_000, 2, 40)])
        frames = [frame(1, 0, 25_000), frame(2, 50_000, 56_000)]
        early, _ = b.earliest(original, frames, 4000)
        self.assertEqual(early.shown[0][0], 35_000)

    def test_rejects_impossible_timestamps(self):
        original = trace([0], [(5000, 0, 1, 40)])
        with self.assertRaisesRegex(ValueError, "decode"):
            b.earliest(original, [frame(1, 0, 2000)], 4000)
        with self.assertRaisesRegex(ValueError, "encode"):
            b.earliest(original, [frame(1, 0, 1000), frame(2, 500, 800)], 4000)

    def test_independent_upper_bound_is_not_projected_gain(self):
        original = trace([0, 10_000], [(102_000, 0, 1, 40), (122_000, 30_000, 2, 40)])
        early, zero = b.earliest(original, [frame(1, 0, 0), frame(2, 30_000, 30_000)], 4000)
        self.assertTrue(zero)
        views = [b.c.project(t, 0, 16, [], 0) for t in (original, early)]
        row = b.summarize(original.changes, 0, 2_000_000, *views, {0: 116_667, 10_000: 116_667}, original.captured)
        self.assertEqual(row["original_overwritten"], 0)
        self.assertEqual(row["early_overwritten"], 1)
        self.assertEqual(row["lost"], 1)
        self.assertEqual(row["late"], 2)
        self.assertEqual(row["late_possible_earlier"], 1)
        self.assertEqual(row["late_possible_on_time"], 0)

    def test_partition_keeps_missing_capture_separate(self):
        view = b.c.View({3: (200_000, 40), 4: (110_000, 40), 5: (99_000, 40)},
                        [], set(range(2, 7)), set(range(3, 7)))
        row = b.summarize(list(range(7)), 0, 200_000, view, view,
                          {4: 110_000, 5: 99_000}, set(range(1, 7)))
        for key in ("not_captured", "no_decode", "original_overwritten", "original_cross_action",
                    "original_over_deadline", "original_timely_visible", "original_outside_horizon"):
            self.assertEqual(row[key], 1, key)
        self.assertEqual(row["original_new_states"], 2)

    def test_decoder_checks_service_including_queued_frames(self):
        t = trace([0], [(5000, 0, 1, 40), (9000, 0, 2, 40)])
        events = [dict(at_us=1000, event="receive", detail="assembled=2"),
                  dict(at_us=5000, event="decode", detail="result=picture", frame_id=1),
                  dict(at_us=9000, event="decode", detail="result=picture", frame_id=2)]
        t.meta["decode_clock"] = "virtual-decode=0"
        with self.assertRaisesRegex(ValueError, "virtual-decode=1"):
            b.verify_decoder(t, events, 4000)
        t.meta["decode_clock"] = "virtual-decode=1"
        b.verify_decoder(t, events, 4000)
        with self.assertRaisesRegex(ValueError, "observed 4000"):
            b.verify_decoder(t, events, 1000)
        with self.assertRaisesRegex(ValueError, "logged decode"):
            b.verify_decoder(t, events[:-1], 4000)
        events[0]["detail"] = "assembled=1"
        with self.assertRaises(ValueError):
            b.verify_decoder(t, events, 4000)

    def test_exact_deadline_and_exclusive_end(self):
        view = b.c.View({0: (100_000, 40), 1: (200_000, 40)}, [], {0, 1}, {0, 1})
        row = b.summarize([0, 1], 0, 200_000, view, view, {0: 100_000, 1: 200_000}, {0, 1})
        self.assertEqual(row["late"], 0)
        self.assertEqual(row["cannot_advance"], 1)


if __name__ == "__main__":
    unittest.main()
