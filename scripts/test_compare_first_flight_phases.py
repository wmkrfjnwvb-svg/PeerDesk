"""Synthetic phase observations on one frozen workload. Never used for product results."""
import csv
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("compare_first_flight_phases.py")
WORLD = SCRIPT.resolve().parents[1] / "crates/e2e/bench/ms144/worlds/0c08ea6101346153.world"


def observations(arm):
    for n, line in enumerate((s for s in WORLD.read_text().splitlines() if s.startswith("phase.")), 1):
        _, action, count = line.split()
        action = action.split("=")[1]
        frames = int(count.split("=")[1])
        us = 33333 * frames
        yield dict(world_hash=WORLD.stem, name="ms-02651", seed=3, codec="h264", width=1280, height=720,
                   phase=n, phase_count=22, action=action, requested_source_fps=30, source_frames=frames,
                   duration_us=us, frames_shown=2, displayed_fps=2e6 / us, sent_datagram_bytes=10000,
                   sent_datagram_bps=80000e6 / us, first_picture_ms=300, first_shown_psnr=39,
                   sharp_ms=300 if action == "idle" else "NA", shown_psnr_p10=39, shown_psnr_p50=40,
                   end_psnr=40, blurry_ms=0, capture_to_display_p50_ms=40, capture_to_display_p95_ms=45,
                   max_wait_ms=50, freezes=0, session_bad=0, first_flight=arm)


def no_display(row):
    row.update(frames_shown=0, displayed_fps=0, sharp_ms="NA", shown_psnr_p10="NA", shown_psnr_p50="NA",
               end_psnr="NA", capture_to_display_p50_ms="NA", capture_to_display_p95_ms="NA",
               max_wait_ms="NA")


class Phases(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / WORLD.name).write_bytes(WORLD.read_bytes())
        self.old = list(observations("arrival-rows"))
        self.new = list(observations("calibrated-wide"))

    def check(self, code=3, before="arrival-rows", after="calibrated-wide"):
        paths = self.root / "a.csv", self.root / "b.csv"
        for filename, rows in zip(paths, (self.old, self.new)):
            with filename.open("w", newline="", encoding="utf-8") as f:
                writer = csv.DictWriter(f, rows[0])
                writer.writeheader()
                writer.writerows(reversed(rows))
        run = subprocess.run([sys.executable, "-IB", SCRIPT, *paths, "--worlds", self.root,
                              "--before-arm", before, "--after-arm", after], capture_output=True, text=True)
        self.assertEqual(run.returncode, code, run.stderr)
        self.assertNotIn("Traceback", run.stderr)
        if code == 2:
            self.assertFalse(run.stdout)
            self.assertIn("invalid evidence", run.stderr)
            return
        self.assertIn("worlds=1 phases=22", run.stderr)
        output = list(csv.DictReader(io.StringIO(run.stdout)))
        self.assertEqual([int(r["phase"]) for r in output], list(range(1, 23)))
        self.assertEqual(output[-1]["scope"], "flight-diagnostic")
        return output, run.stderr

    def test_preserves_both_labels_and_never_passes(self):
        for row in self.new:
            row["first_flight"] = "calibrated-rows"
        rows, summary = self.check(after="calibrated-rows")
        self.assertEqual(rows[0]["before_first_flight"], "arrival-rows")
        self.assertEqual(rows[0]["after_first_flight"], "calibrated-rows")
        self.assertEqual(rows[1]["before_missing"], "")
        self.assertIn("regressed_phases=0", summary)
        self.assertNotIn("PASS", summary)

    def test_count_first_picture_once_and_costs_per_phase_without_offsets(self):
        for row in self.new:
            row.update(first_picture_ms=299, first_shown_psnr="38.9999999999999999999")
        self.new[0]["sharp_ms"] = 299
        self.new[1].update(freezes=1, max_wait_ms=350, capture_to_display_p95_ms=62,
                           frames_shown=1, displayed_fps=1e6 / self.new[1]["duration_us"])
        for i, n in [(1, 10001), (2, 8000)]:
            self.new[i].update(sent_datagram_bytes=n, sent_datagram_bps=n * 8e6 / self.new[i]["duration_us"])
        rows, summary = self.check()
        self.assertEqual(rows[0]["worse"], "first_shown_psnr")
        self.assertEqual(rows[0]["delta_first_picture_ms"], "-1")
        self.assertEqual(rows[1]["delta_first_picture_ms"], "")
        self.assertEqual(rows[1]["delta_sent_datagram_bytes"], "1")
        self.assertIn("first_shown_psnr paired=1 worse=1", summary)
        self.assertIn("sent_datagram_bytes paired=22 worse=1", summary)
        for name in ("freezes", "max_wait_ms", "displayed_fps", "capture_to_display_p95_ms",
                     "sent_datagram_bytes", "sent_datagram_bps"):
            self.assertIn(name, rows[1]["worse"].split())

    def test_partial_metrics_and_later_phases_survive_zero_display(self):
        no_display(self.new[2])
        self.new[2].update(freezes=1, max_wait_ms=317)
        self.new[4].update(sharp_ms="NA", end_psnr="NA")
        self.new[-1].update(blurry_ms=1)
        rows, summary = self.check()
        self.assertEqual(rows[2]["delta_shown_psnr_p10"], "NA")
        self.assertIn("shown_psnr_p10", rows[2]["lost"])
        self.assertEqual(rows[2]["delta_freezes"], "1")
        self.assertEqual(rows[2]["delta_max_wait_ms"], "267")
        self.assertIn("sharp_ms", rows[4]["after_missing"])
        self.assertEqual(rows[-1]["worse"], "blurry_ms")
        self.assertIn("shown_psnr_p10 paired=21 worse=0", summary)
        self.assertIn("after_zero_display=1", summary)

    def test_first_picture_in_second_phase_and_session_errors(self):
        no_display(self.new[0])
        self.new[0]["blurry_ms"] = "NA"
        for row in self.new:
            row.update(first_picture_ms=1400, session_bad=1)
        rows, summary = self.check()
        self.assertEqual(rows[0]["delta_first_picture_ms"], "1100")
        self.assertIn("session_bad paired=1 worse=1", summary)
        self.assertEqual(rows[0]["delta_max_wait_ms"], "NA")

    def test_undelivered_picture_is_missing_and_traffic_still_counts(self):
        for row in self.new:
            no_display(row)
            row.update(first_picture_ms="NA", first_shown_psnr="NA", blurry_ms="NA")
        rows, summary = self.check()
        self.assertEqual(rows[0]["delta_first_picture_ms"], "NA")
        self.assertIn("first_picture_ms", rows[0]["lost"])
        self.assertIn("sent_datagram_bytes paired=22", summary)
        self.assertIn("after_zero_display=22", summary)
        self.new[-1]["end_psnr"] = 39
        self.check(2)

    def test_impossible_first_picture_and_duplicate_rows(self):
        self.new[0]["sharp_ms"] = 299
        self.check(2)
        self.new[0]["sharp_ms"] = 300
        self.new.append(self.new[-1])
        self.check(2)

    def test_bad_identity_schema_session_and_numeric_evidence(self):
        for change in (dict(first_flight="verified"), dict(world_hash="abc"), dict(name="other"),
                       dict(seed=5), dict(action="idle"), dict(codec="fake"), dict(phase=1),
                       dict(requested_source_fps=60), dict(source_frames=10), dict(phase_count=21),
                       dict(first_picture_ms=302), dict(session_bad=1), dict(sharp_ms=0),
                       dict(displayed_fps="NaN"), dict(displayed_fps=50), dict(freezes=-1),
                       dict(sent_datagram_bytes=2**64), dict(sent_datagram_bps=1),
                       dict(end_psnr=100), dict(max_wait_ms="inf"), dict(blurry_ms=4000),
                       dict(shown_psnr_p10=41), dict(capture_to_display_p50_ms=46)):
            with self.subTest(change=change):
                self.new[1] = dict(self.new[1], **change)
                self.check(2)
                self.new[1] = list(observations("calibrated-wide"))[1]
        self.new[0]["other_column"] = 0
        self.check(2)

    def test_reject_missing_phases_mixed_models_wrong_and_equal_arms(self):
        for name in ["unknown", "fluid-arrival-rows", "arrival-rows", "unlabelled"]:
            for row in self.new:
                row["first_flight"] = name
            self.check(2, after=name)
        self.new = list(observations("calibrated-wide"))
        self.old.pop()
        self.new.pop()
        self.check(2)


if __name__ == "__main__":
    unittest.main()
