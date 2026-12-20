"""Offline tests for the independent outage diagnostic."""
import hashlib
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import recovery as r  # noqa: E402


class Recovery(unittest.TestCase):
    def test_wait_for_sustained_path(self):
        self.assertEqual(r.interval([0, 8, 0, 173, 0, 1000, 1000, 1400, 0, 1200], 1000, 3),
                         (5, 8))
        self.assertEqual(r.interval([0]+[1000]*8, 1000, 8), (1, 9))
        with self.assertRaises(ValueError):
            r.interval([1200]*7+[0]+[1000]*7, 1000, 8)

    def test_extend_only_after_last_frame(self):
        text = ("name fixture\nfps 30\nseed 7\nstart_bps 1000\nphases 1\n"
                "phase.0 action=idle frames=30\nseg.a-lan.fwd capacity=const:5000\n"
                "seg.b-egress.fwd capacity=trace:repeat:1000000@0,1000000@0,"
                + ",".join(["1000000@1000"]*8)+"\n")
        expected = text.replace("phases 1", "phases 2").replace(
            "seg.a-lan.fwd", "phase.1 action=dragging frames=271\nseg.a-lan.fwd")
        with tempfile.TemporaryDirectory() as tmp, patch.object(
                r, "SOURCE_SHA", hashlib.sha256(text.encode()).hexdigest()), patch.object(
                r, "WORLD_SHA", hashlib.sha256(expected.encode()).hexdigest()):
            source, out = Path(tmp)/"source.world", Path(tmp)/"run"
            source.write_text(text)
            info = r.inputs(source, out, True)
            self.assertEqual(info["recovery_us"], 2*r.US)
            self.assertGreaterEqual(info["simulation_end_us"], 10*r.US)
            self.assertLess(info["simulation_end_us"], 10*r.US+33_333)
            path = out/"worlds"/(r.WORLD+".world")
            self.assertEqual(path.read_text(), expected)
            self.assertEqual(source.read_text(), text)
            with self.assertRaises(ValueError):
                r.inputs(source, out, True)
            path.write_text(expected.replace("seed 7", "seed 8"))
            with self.assertRaises(ValueError):
                r.inputs(source, out, False)
            source.write_text(text.replace("@0", "@1"))
            with self.assertRaises(ValueError):
                r.plan(source)

    def test_first_original_by_arrival_and_half_open_horizon(self):
        kinds = ["original", "parity", "rtx", "probe", "original", "original", "original"]
        sent = [dict(seq=i, frame=i, kind=k, at_us=30) for i, k in enumerate(kinds)]
        arrivals = [dict(seq=i, arrived_us=t) for i, t in enumerate([99, 100, 101, 102, 190, 120, 200])]
        self.assertEqual(r.first_original(sent, arrivals, 100, 200)["seq"], 5)
        self.assertIsNone(r.first_original(sent, arrivals, 100, 120))
        with self.assertRaises(ValueError):
            r.first_original(sent, [dict(seq=0, arrived_us=1)], 0, 200)

    def test_original_sent_before_recovery_is_not_a_new_send(self):
        sent = [dict(seq=i, frame=i, kind="original", at_us=t)
                for i, t in enumerate([99, 105, 100, 110])]
        arrivals = [dict(seq=i, arrived_us=t) for i, t in enumerate([101, 190, 120, 200])]
        self.assertEqual(r.first_original(sent, arrivals, 100, 200)["seq"], 0)
        new = r.first_original(sent, arrivals, 100, 200, new_send=True)
        self.assertEqual((new["seq"], new["delay_us"], new["sent_us"]), (2, 20, 100))
        self.assertIsNone(r.first_original(sent, arrivals, 100, 120, new_send=True))

    def test_old_sources_and_repeats_do_not_restore_motion(self):
        old = [(80, 75), (100, 75), (110, 90), (150, 90), (200, 140)]
        missing = r.fresh_stats(old, 100, 200)
        self.assertEqual(missing["first_picture_us"], 0)
        self.assertEqual(missing["first_picture_source_us"], 75)
        self.assertIsNone(missing["first_fresh_us"])
        self.assertIsNone(missing["stable_start_us"])
        new = r.fresh_stats(old+[(210, 140), (220, 165)], 100, 300)
        self.assertEqual((new["first_fresh_us"], new["fresh_states"]), (100, 2))
        self.assertEqual(new["max_gap_us"], 20)
        self.assertIsNone(r.fresh_stats([], 100, 300)["first_picture_us"])

    def test_capture_after_recovery_can_still_be_old_content(self):
        events = r.receiver_events([0, 95, 120], [(115, 110, 1, 33), (130, 120, 2, 35)])
        self.assertEqual(events, [(115, 95), (130, 120)])
        stats = r.fresh_stats(events, 100, 140)
        self.assertEqual(stats["first_picture_us"], 15)
        self.assertEqual(stats["first_fresh_us"], 30)

    def test_long_33333us_series_uses_non_display_starts(self):
        times = [i*33_333 for i in range(240)]
        # [0, 1s) contains 31. Moving forward by one microsecond excludes t=0.
        stats = r.fresh_stats([(t, t) for t in times], 0, 8*r.US)
        self.assertEqual(stats["stable_start_us"], 1)
        self.assertEqual(stats["stable_confirmed_us"], r.US+1)
        self.assertIsNone(r.first_stable(times, r.US, start=0))

    def test_first_and_last_blank_and_horizon(self):
        times = [50_001+i*32_000 for i in range(30)]
        self.assertEqual(r.first_stable(times, r.US, start=0), 0)
        self.assertIsNone(r.first_stable([t+1 for t in times], r.US, start=0))
        self.assertEqual(r.first_stable([t+1 for t in times], r.US+1, start=0), 1)
        mirrored = [r.US-t for t in reversed(times)]
        self.assertEqual(r.first_stable(mirrored, r.US, start=0), 0)
        self.assertIsNone(r.first_stable([t-1 for t in mirrored], r.US, start=0))

    def test_stability_needs_a_complete_second_and_bounded_gaps(self):
        times = [1000+i*33_333 for i in range(30)]
        end = r.US+1000
        self.assertEqual(r.first_stable(times, end), 1000)
        self.assertIsNone(r.first_stable(times, end-1))
        self.assertIsNone(r.first_stable(times[:-1], end))
        self.assertIsNone(r.first_stable([*times, end-1], end))
        self.assertIsNone(r.first_stable([1000+i*10_000 for i in range(30)], end))
        times[1] = times[0]+50_001
        self.assertEqual(r.first_stable(times, end), 1000)
        times[1] += 1
        self.assertIsNone(r.first_stable(times, end))
        stats = r.fresh_stats([(t, t) for t in times]+[(t+2*r.US, t+2*r.US) for t in times[2:]],
                              1000, 3*r.US+1000)
        self.assertIsNone(stats["stable_start_us"])


if __name__ == "__main__":
    unittest.main()
