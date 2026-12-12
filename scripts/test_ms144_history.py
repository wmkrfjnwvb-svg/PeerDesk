"""历史快照只能在冻结的 144 个世界内逐场跟踪。"""
import csv
from pathlib import Path
import runpy
import tempfile
import unittest

H = runpy.run_path(str(Path(__file__).with_name("ms144_history.py")))


class History(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = H["baseline"]()
        cls.first = cls.base["00f9a3aeb2f4423d"]

    def test_no_change_for_order_or_clock(self):
        rows = {k: dict(v, wall_ms="0.1") for k, v in reversed(self.base.items())}
        report = H["compare"](self.base, self.base, rows)
        self.assertEqual(report["changed_worlds"], 0)
        self.assertEqual(report["failed"], 0)

    def test_regression_identity_tracks_world_metric_and_phase(self):
        a = self.first
        key = a["world_hash"]
        before = self.base.copy()
        after = self.base.copy()
        phases = a["sharp_ms"].split(";")
        phases[1:3] = ["9", "3"]
        before[key] = dict(a, frames="1", sharp_ms=";".join(phases))
        phases[1:4] = ["-", "0", "1"]
        windows = a["window_bytes"].split(";")
        windows[2] = str(int(windows[2]) + 1)
        after[key] = dict(a, frames="2", sharp_ms=";".join(phases),
                          sent_bytes=str(int(a["sent_bytes"]) + 1), window_bytes=";".join(windows))
        report = H["compare"](self.base, before, after)
        self.assertEqual(report["failed"], 4)
        self.assertEqual(report["adjacent_failed"], 3)
        self.assertEqual(report["added"], 2)
        self.assertEqual(report["retained"], 2)
        self.assertEqual(report["cleared"], 1)
        self.assertEqual(report["worlds"][key]["first_window"], 2)
        self.assertEqual(report["worlds"][key]["retained"], ["frames", "sharp_ms[1]"])

    def test_same_traffic_can_still_regress(self):
        a = self.first
        key = a["world_hash"]
        after = dict(self.base)
        after[key] = dict(a, blurry_ms=str(int(a["blurry_ms"]) + 1))
        report = H["compare"](self.base, self.base, after)
        self.assertEqual(report["failed_same_windows"], 1)
        self.assertIsNone(report["worlds"][key]["first_window"])

    def test_rejects_bad_snapshots(self):
        rows = [self.first] + [v for v in self.base.values() if v != self.first]
        patches = (
            dict(codec="fake"), dict(seed="0"), dict(session="other"), dict(error="oops"),
            dict(window_bytes=self.first["sent_bytes"]), dict(sent_bytes="12"),
            dict(sharp_ms="0"), dict(frames="-"), dict(blurry_ms="NaN"), dict(fingerprint=""),
        )
        cases = [rows[:-1], rows + rows[:1]]
        cases.extend([dict(self.first, **p)] + rows[1:] for p in patches)
        for invalid in cases:
            with self.subTest(first=invalid[0]), tempfile.TemporaryDirectory() as d:
                path = Path(d) / "bad.csv"
                with path.open("w", newline="", encoding="utf-8") as out:
                    writer = csv.DictWriter(out, self.first)
                    writer.writeheader()
                    writer.writerows(invalid)
                with self.assertRaises(ValueError):
                    H["load"](path, self.base)


if __name__ == "__main__":
    unittest.main()
