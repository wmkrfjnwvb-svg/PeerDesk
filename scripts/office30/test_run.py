import csv
from pathlib import Path
import tempfile
import unittest
from real import replay
import run


class Validate(unittest.TestCase):
    def test_select_and_fail_closed_on_different_encoder_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, cases = run.generate(root / "sources", "history", False, ["hist-work"])
            self.assertEqual(len(cases), 1)
            world = next(iter(cases))
            folder = root / "candidate" / world
            folder.mkdir(parents=True)
            (folder / "result.csv").write_text("name,world_hash,error\nhist-work," + world + ",\n")
            (folder / "office30.txt").write_text("office30=1\n")
            (folder / "temporal.txt").write_text("temporal=0\n")
            with self.assertRaisesRegex(ValueError, "temporal"):
                run.verify(folder.parent, cases, True, False)
            (folder / "temporal.txt").write_text("temporal=1\n")
            run.verify(folder.parent, cases, True, False)
            with self.assertRaisesRegex(ValueError, "office30"):
                run.verify(folder.parent, cases, False, False)
            with self.assertRaisesRegex(ValueError, "virtual-decode"):
                run.verify(folder.parent, cases, True, True)

    def test_measured_coverage_is_separate_from_pacing(self):
        frame = dict(source="P0001", frame_id="1", done_us="1000", bytes="120000",
                     kind="0", capture_us="1", encode_us="500", settled_us="50000",
                     queue_us="", rtt_us="")
        model = dict(frame, service_bps="8000000", paced_us="", clock_wait_us="0")
        actual = replay.summarize("P0001", [(frame, model)])
        self.assertEqual((actual["cover_us_p95"], actual["paced_censored"]), (49000, 1))
        self.assertIsNone(actual["paced_us_p95"])
        with self.assertRaisesRegex(ValueError, "unpaired"):
            replay.summarize("P0001", [(frame, dict(model, frame_id="2"))])

    def test_censoring_cannot_hide_a_regression(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = dict(source="P0001", frames=2, payload_bytes=1, paced_eligible=2,
                       paced_censored=0, paced_over_period=1, paced_us_p95=50000)
            p = Path(tmp) / "old.csv"
            with p.open("w") as f:
                w = csv.DictWriter(f, old)
                w.writeheader()
                w.writerow(old)
            self.assertFalse(replay.regressions([old], p))
            self.assertTrue(replay.regressions([dict(old, paced_us_p95=None)], p))
            self.assertTrue(replay.regressions([dict(old, paced_censored=1)], p))


if __name__ == "__main__":
    unittest.main()
