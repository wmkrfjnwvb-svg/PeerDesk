"""严格比较必须拒绝任一退化、失配或不完整的数据。"""

import csv
import runpy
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
