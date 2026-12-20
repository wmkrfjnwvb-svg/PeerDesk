"""Motion evidence must be conserved for every placement of the display clock."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import diagnose as d  # noqa: E402


class Stages(unittest.TestCase):
    def test_separate_missing_decode_late_and_overwrite(self):
        view = d.c.View({50: (100, 38), 60: (97, 42)}, [], set(), {50, 60, 70})
        captured = {20, 30, 40, 50, 60, 70}
        ready = {30: 100, 40: 85, 50: 89, 60: 90, 70: 99}
        values = [d.classify(t, 100, captured, ready, view) for t in range(10, 80, 10)]
        self.assertEqual(values, [*d.STAGES, "late_refresh"])

    def test_short_segment_never_generates_a_complete_window(self):
        t = d.c.Trace({}, [0, 80_000, 90_000], [("Scrolling", 0, 100_000)], {0, 80_000}, [])
        r = d.analyze(t, {90_000: "new_reason"})
        self.assertEqual(r["short_offsets"], 16)
        self.assertEqual(r["source_offsets"], 48)
        self.assertEqual(r["no_shown"], 32)
        self.assertEqual(r["decision_other"], 16)
        self.assertEqual(r["steady_window_us"], 0)

    def test_same_source_repeats_cannot_hide_missing_frames(self):
        t = d.c.Trace({}, [0, 50_000], [("Dragging", 0, 2_000_000)], {0},
                      [(10_000, 0, 1, 30), (80_000, 2_000, 2, 35)])
        r = d.analyze(t, {50_000: "key_pending"})
        self.assertEqual(r["visible"], 16)
        self.assertEqual(r["decision_key_pending"], 16)
        self.assertEqual(r["gap_bad_offsets"], 16)
        self.assertEqual(r["under25_us"], 16 * 800_001)

    def test_count_high_and_low_windows_separately(self):
        for hz, bucket in [(24, "under25_us"), (29, "from25to29_us"),
                           (30, "exact30_us"), (31, "above30_us")]:
            changes = [i*d.c.US//hz for i in range(hz*2)]
            t = d.c.Trace({}, changes, [("Scrolling", 0, 2*d.c.US)], set(changes),
                          [(cap, cap, fid, 30) for fid, cap in enumerate(changes, 1)])
            r = d.analyze(t, {})
            self.assertEqual(r[bucket], 16 * 800_001)

    def test_several_outputs_do_not_create_several_presentation_events(self):
        events = [dict(event="receive", seq=str(i), at_us=10, detail=f"assembled={i} decoded={i}")
                  for i in (0, 1, 3, 5)]
        sent = [dict(seq="5", at_us=4, kind="original"), dict(seq="3", at_us=9, kind="rtx")]
        self.assertEqual(d.batch_counts(events, sent), dict(decoded=9, multi_release_packets=2,
                                                          extra_outputs=6, rtx_extra_outputs=2))
        for invalid in (sent[:1], sent + sent, [sent[0], dict(sent[1], at_us=11)],
                        [sent[0], dict(sent[1], kind="probe")]):
            with self.assertRaises(ValueError):
                d.batch_counts(events, invalid)
        with self.assertRaises(KeyError):
            d.batch_counts([dict(event="receive", detail="assembled=1")], [])

    def test_later_frame_with_same_source_can_supply_the_first_display(self):
        t = d.c.Trace({}, [0, 500_000], [("Dragging", 0, 2_000_000)], {0, 500_000},
                      [(100_000, 50_000, 2, 32), (2_000_001, 500_000, 3, 40)])
        r = d.analyze(t, {})
        self.assertEqual((r["visible"], r["shown_after_end"], r["no_shown"]), (16, 16, 0))

    def test_reject_incomplete_debug_counts(self):
        t = d.c.Trace(dict(name="demo", seed="55"), [0], [("Dragging", 0, 100_000)], {0},
                      [(5, 0, 1, 32)])
        ref = dict(suite="net", name="demo", seed="55", candidate_steady_window_us="0",
                   candidate_steady_lt25_us="0", candidate_steady_eq30_us="0")
        with patch.object(d.c, "load", return_value=t), patch.object(d.c, "read", return_value=[]):
            with self.assertRaisesRegex(ValueError, "receive and display records disagree"):
                d.inspect(Path("archive"), "case", ref, "candidate")

    def test_reject_mismatched_original_windows(self):
        meta = dict(name="demo", seed="55")
        t = d.c.Trace(meta, [0], [("Dragging", 0, 2_000_000)], {0}, [])
        with patch.object(d.c, "load", return_value=t), patch.object(d.c, "read", return_value=[]):
            with self.assertRaisesRegex(ValueError, "steady_window_us differs"):
                d.inspect(Path("archive"), "case", dict(suite="net", candidate_steady_window_us="0",
                                                        **meta), "candidate")
