"""锁住 02703/11 首份尾片请求和下一帧的包序。脚本只核对已导出的真实回放。"""

import csv
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parent


def rows(name, run):
    with (ROOT / (name + ".csv")).open(encoding="utf-8", newline="") as f:
        return [r for r in csv.DictReader(f) if r["run"] == run]


class FirstNack(unittest.TestCase):
    def test_first_check_crosses_the_existing_age_boundary(self):
        for run, age, nacks in (("base", 9985, ""), ("burst", 11039, "82:2|82:3|82:4|82:5")):
            packets = rows("packets", run)
            first = min(int(p["arrived_us"]) for p in packets if p["frame"] == "82")
            report = next(r for r in rows("feedback", run) if "82:" in r["progress"])
            self.assertEqual(report["progress"], "82:2")
            self.assertEqual(int(report["generated_us"]), 7_580_000)
            self.assertEqual(7_580_000 - first, age)
            self.assertEqual(report["nacks"], nacks)
            self.assertEqual(report["scheduled"], nacks)

    def test_four_late_repairs_split_the_next_frame(self):
        for run, count in (("base", 0), ("burst", 4)):
            packets = rows("packets", run)
            fragments = {int(p["fragment"]): int(p["seq"]) for p in packets
                         if p["frame"] == "83" and p["kind"] == "original"}
            between = [p for p in packets if fragments[5] < int(p["seq"]) < fragments[6]]
            self.assertEqual(len(between), count)
            if count:
                self.assertEqual([(p["frame"], p["kind"], p["fragment"]) for p in between],
                                 [("82", "rtx", str(i)) for i in range(2, 6)])
                self.assertEqual(sum(int(p["wire_bytes"]) for p in between), 4640)
                self.assertEqual([int(p["arrived_us"]) for p in between],
                                 [7693057, 7701584, 7711381, 7721798])
                frame = next(f for f in rows("frames", run) if f["frame_id"] == "82")
                self.assertTrue(all(int(p["arrived_us"]) > int(frame["shown_us"]) for p in between))

    def test_settlement_and_first_visible_response(self):
        for run, waits in (("base", (7696610, 7726696, 8133252, 204798)),
                           ("burst", (7732672, 7767943, 8199918, 249703))):
            frames = {int(r["frame_id"]): r for r in rows("frames", run)}
            self.assertEqual(set(frames), set(range(82, 87)))
            reports = rows("feedback", run)
            for i, f in frames.items():
                ack = next(r for r in reports if r["processed_us"] == f["settled_us"]
                           and 0 <= int(r["floor"]) - i < 32)
                self.assertTrue(int(ack["delivered"]) & (1 << (int(ack["floor"]) - i)))
            self.assertLess(int(frames[85]["captured_us"]), 7_999_920)
            self.assertEqual(frames[86]["trigger_frame"], "86")
            self.assertEqual((int(frames[83]["shown_us"]), int(frames[83]["settled_us"]),
                              int(frames[86]["captured_us"]), int(frames[86]["shown_us"]) - 7_999_920),
                             waits)


if __name__ == "__main__":
    unittest.main()
