"""对照中即便有缺测，也必须保留所有阶段的退步和原验收状态。"""
import csv
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE / "test_compare_desktop_metrics.py"))["BASE"]
SCRIPT = HERE / "phase_diagnostics.py"


class Diagnostics(unittest.TestCase):
    def compare(self, before, after, expected):
        with tempfile.TemporaryDirectory() as folder:
            paths = []
            for label, rows in [("before", before), ("after", after)]:
                path = Path(folder) / label
                with path.open("w", newline="") as stream:
                    out = csv.DictWriter(stream, BASE.keys())
                    out.writeheader()
                    out.writerows(rows)
                paths.append(path)
            run = subprocess.run([sys.executable, "-I", SCRIPT, *paths],
                                 text=True, capture_output=True, check=False)
            self.assertEqual(run.returncode, expected, run.stderr)
            return list(csv.DictReader(io.StringIO(run.stdout)))

    def test_incomplete_early_phase_does_not_hide_a_later_loss(self):
        idle = dict(BASE, phase_count=2, sharp_ms="NA")
        moving = dict(idle, phase=2, action="video")
        rows = self.compare([idle, moving],
                            [dict(moving, end_psnr=39, freezes=2), idle], 2)
        self.assertEqual([(r["phase"], r["field"], r["status"]) for r in rows], [
            ("1", "sharp_ms", "missing"), ("2", "end_psnr", "worse"),
            ("2", "freezes", "worse")])

    def test_complete_runs_keep_original_gate(self):
        self.assertEqual(self.compare([BASE], [BASE], 0), [])
        rows = self.compare([BASE], [dict(BASE, end_psnr=42, first_picture_ms=1500)], 1)
        self.assertEqual([r["status"] for r in rows], ["better", "worse"])

    def test_missing_picture_is_reported_even_if_other_values_hold(self):
        empty = dict(BASE, frames_shown=0, displayed_fps=0, end_psnr="NA")
        rows = self.compare([BASE], [empty], 2)
        self.assertIn(("frames_shown", "no_picture"),
                      [(r["field"], r["status"]) for r in rows])
        self.assertIn(("end_psnr", "missing"),
                      [(r["field"], r["status"]) for r in rows])

    def test_mismatched_keys_and_bad_values_are_not_compared(self):
        for after in ([BASE, BASE], [dict(BASE, seed=1)], [dict(BASE, action="video")],
                      [dict(BASE, end_psnr="nan")], [dict(BASE, phase_count=2)]):
            with self.subTest(after=after):
                self.assertEqual(self.compare([BASE], after, 2), [])


if __name__ == "__main__":
    unittest.main()
