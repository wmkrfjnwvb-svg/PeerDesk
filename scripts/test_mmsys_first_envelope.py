"""Offline fixtures test layout-1 bounds and evidence checks, never network performance."""
import csv
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("mmsys_first_envelope.py")
E = runpy.run_path(str(SCRIPT))


class Envelope(unittest.TestCase):
    def test_rate_change_waits_for_the_next_source_boundary(self):
        spans = E["spans"]([(0, 0, 0), (60, 8_000_000, 0)])
        # The new rate starts at tick 2 (66,666 us), not 60 ms.
        self.assertEqual(E["service"](spans, 0, 66_666), (0, 0))
        self.assertEqual(E["service"](spans, 0, 70_000), (3334, 3334))

    def test_old_rate_may_cover_queued_packets_and_one_last_datagram(self):
        spans = E["spans"]([(0, 8_000_000, 0), (60, 0, 0)])
        fluid, upper = E["service"](spans, 0, 400_000)
        self.assertEqual(fluid, 66_666)
        self.assertEqual(upper, 66_666 + 200_000 + 1200)
        self.assertEqual(E["service"](spans, 100_000, 400_000), (0, 0))

    def test_loss_is_not_a_capacity_discount_and_overlaps_are_not_added(self):
        spans = E["spans"]([(0, 4_000_000, 500), (60, 4_000_000, 1000)])
        self.assertEqual(E["service"](spans, 0, 150_001), (75_000, 75_000))
        with self.assertRaises(ValueError):
            E["spans"]([(0, 161_000_000, 0)])

    def test_distinguishes_raw_shortfall_from_encoding_and_propagation(self):
        self.assertEqual(E["reason"](False, 52_973, 50_000), "raw_short")
        self.assertEqual(E["reason"](False, 52_974, 52_973), "time_short")
        self.assertEqual(E["reason"](False, 52_974, 52_974), "investigate")
        self.assertEqual(E["reason"](True, 60_000, 52_974), "passed")

    def test_observed_deadlines_are_independent_from_possible_service(self):
        gate = E["B"]
        row = dict(gate.FIXED, name="example", first_flight="carry28", world_hash="key",
                   frames_shown="1", first_picture_ms="1000.001", first_shown_psnr="38",
                   sharp_ms="1000.001", blurry_ms="0", session_bad="0")
        periods = E["spans"]([(0, 1_000_000, 200), (600, 1_000_000, 1000)])
        first, second = E["diagnose"](row, "key", "case", periods)
        self.assertEqual(first["reason"], "investigate")
        self.assertEqual(second["reason"], "passed")
        self.assertEqual(first["arrival_upper_bytes"], 99_668)
        self.assertLess(first["outside_blackouts_upper_bytes"], first["arrival_upper_bytes"])
        self.assertEqual(second["missing_assessment"], "NA")

    def test_full_set_is_required_and_missing_does_not_mean_insufficient_all_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wan = root / "wan"
            subprocess.run([sys.executable, "-IB", SCRIPT.with_name("mmsys_worlds.py"),
                            "--cases", "all", "--out", wan, "--workload", "startup",
                            "--rtt-ms", "180", "--sizes", "1440x900", "--fps", "30",
                            "--seconds", "10", "--encode-us", "150000"], check=True,
                           capture_output=True)
            manifest = wan / "manifest.csv"
            gate = E["B"]
            missing = dict.fromkeys(gate.PICTURE, "NA")
            rows = [dict(gate.FIXED, **missing, name=name, world_hash=h, first_flight="carry28",
                         frames_shown=0, session_bad=0) for name, h, _, _ in gate.worlds(manifest)]

            def run(items, status=2):
                path = root / "input.csv"
                with path.open("w", newline="", encoding="utf-8") as stream:
                    writer = csv.DictWriter(stream, rows[0])
                    writer.writeheader()
                    writer.writerows(items)
                out = subprocess.run([sys.executable, "-IB", SCRIPT, path, "--manifest", manifest],
                                     text=True, capture_output=True, check=False)
                self.assertEqual(out.returncode, status, out.stderr)
                if status:
                    self.assertFalse(out.stdout)
                return list(csv.DictReader(io.StringIO(out.stdout)))

            results = run(reversed(rows), 0)
            self.assertEqual(len(results), 150)
            self.assertTrue(all(r["missing"] == "1" for r in results))
            self.assertTrue(any(r["reason"] == "raw_short" and r["missing_assessment"] == "unresolved"
                                for r in results))
            run(rows[:-1])
            run([dict(rows[0], first_flight="verified"), *rows[1:]])
            run([dict(rows[0], first_picture_ms="1", sharp_ms="1", first_shown_psnr="40",
                      blurry_ms="0", frames_shown=1), *rows[1:]])


if __name__ == "__main__":
    unittest.main()
