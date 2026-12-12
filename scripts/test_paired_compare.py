"""严格比较必须拒绝任一退化、失配或不完整的数据。"""

import csv
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

compare = runpy.run_path(str(Path(__file__).with_name("paired-compare.py")))


def sample():
    row = dict.fromkeys(compare["LOWER"] + compare["HIGHER"] + compare["IDENTITY"], "1")
    return dict(row, error="", sharp_ms="0;200;-", world_hash="key")


class StrictComparison(unittest.TestCase):
    def check(self, **changes):
        old = sample()
        return list(compare["regressions"]({"key": old}, {"key": dict(old, **changes)}))

    def test_ties_and_improvements(self):
        self.assertFalse(self.check())
        self.assertFalse(self.check(blurry_ms="0", frames="2", sharp_ms="0;150;5"))

    def test_neither_averaging_nor_rounding_can_hide_a_regression(self):
        self.assertEqual(len(self.check(frames="2", picture_latency_p95_ms="1.00000001")), 1)
        self.assertEqual(len(self.check(sharp_ms="1;100;5")), 1)
        self.assertEqual(len(self.check(shown_psnr_p10_mean="0.999", sharp_ms="0;-;5")), 2)
        self.assertEqual(len(self.check(first_picture_ms="-")), 1)
        self.assertEqual(len(self.check(sent_bytes="2", probe_bytes="0")), 1)
        self.assertEqual(len(self.check(sent_bytes="0", probe_bytes="2")), 1)

    def test_segment_delays_are_checked_independently(self):
        row = dict(sample(), seg_max_queue_ms="20;40")
        new = dict(row, seg_max_queue_ms="21;10")
        changes = list(compare["regressions"]({"key": row}, {"key": new}))
        self.assertEqual(len(changes), 1)
        self.assertIn("seg_max_queue_ms[0]", changes[0])

    def test_invalid_data(self):
        for changed in (dict(frames="NaN"), dict(stalls="inf"),
                        dict(seed="2"), dict(sharp_ms="0;1"), dict(sharp_ms="0;bad;-")):
            with self.assertRaises(ValueError):
                self.check(**changed)
        with self.assertRaises(ValueError):
            list(compare["regressions"]({"key": sample()}, {}))

    def strict_cli(self, old, new, flag="--strict"):
        with tempfile.TemporaryDirectory() as folder:
            paths = []
            for name, row in (("old", old), ("new", new)):
                path = Path(folder) / name
                with path.open("w", newline="", encoding="utf-8") as handle:
                    writer = csv.DictWriter(handle, fieldnames=row)
                    writer.writeheader()
                    writer.writerow(row)
                paths.append(path)
            script = Path(__file__).with_name("paired-compare.py")
            run = subprocess.run([sys.executable, "-IB", script, *paths, flag],
                                 text=True, capture_output=True, check=False)
            self.assertNotIn("Traceback", run.stderr)
            return run.returncode

    def test_invalid_numbers_are_not_improvements_or_equal_evidence(self):
        for bad in (dict(sent_bytes="-1"), dict(frames="1_0"), dict(frames="1.5"),
                    dict(sharp_ms="0;-1;-"), dict(seg_max_queue_ms="-1")):
            with self.subTest(bad=bad):
                self.assertNotEqual(self.strict_cli(sample(), dict(sample(), **bad)), 0)
        for bad in (dict(frames="-"), dict(sent_bytes="-"), dict(base_one_way_ms="NaN"),
                    dict(seed="NaN"), dict(sim_s="inf"), dict(source_hash="  "),
                    dict(sender_fps="NaN"), dict(target_fps="inf")):
            row = dict(sample(), **bad)
            with self.subTest(bad=bad):
                self.assertNotEqual(self.strict_cli(row, row), 0)

    def test_strict_rejects_mismatched_session_or_explicit_settings(self):
        row = dict(sample(), session="abc", target_fps="144", sender_fps="144",
                   quality="auto", usage_mode="everyday")
        self.assertEqual(self.strict_cli(row, row), 0)
        for bad in (dict(session="def"), dict(target_fps="240", sender_fps="240"),
                    dict(quality="ultra"), dict(usage_mode="design", sender_fps="30")):
            with self.subTest(bad=bad):
                self.assertNotEqual(self.strict_cli(row, dict(row, **bad)), 0)
        self.assertNotEqual(self.strict_cli(row, sample()), 0)

    def test_incomplete_path_cannot_hide_missing_segment_values(self):
        plain = dict(sample(), seg_mean_queue_ms="-", seg_max_queue_ms="-")
        self.assertEqual(self.strict_cli(plain, plain), 0)
        self.assertNotEqual(self.strict_cli(plain, sample()), 0)
        for bad in (dict(seg_max_queue_ms="1;2"), dict(seg_mean_queue_ms="-"),
                    dict(seg_mean_queue_ms="1;-", seg_max_queue_ms="1;2")):
            with self.subTest(bad=bad):
                row = dict(sample(), **bad)
                self.assertNotEqual(self.strict_cli(row, row), 0)

    def test_typo_cannot_turn_the_strict_gate_into_a_zero_exit_report(self):
        self.assertNotEqual(self.strict_cli(sample(), dict(sample(), sent_bytes="2"), "--strcit"), 0)

    def test_unusable_csv_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "data.csv"
            for rows in ([], [sample(), sample()], [dict(sample(), error="failed")]):
                with file.open("w", newline="", encoding="utf-8") as handle:
                    writer = csv.DictWriter(handle, fieldnames=sample())
                    writer.writeheader()
                    writer.writerows(rows)
                with self.assertRaises(ValueError):
                    compare["load_strict"](file)


if __name__ == "__main__":
    unittest.main()
