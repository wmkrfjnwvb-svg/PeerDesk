"""Replay stored, anonymized experimental observations against the frozen network inputs."""
from collections import Counter
import csv
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
BENCH = TOOLS.parent / "crates/e2e/bench/mmsys-startup"
INPUT = BENCH / "observations"


class Observations(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        subprocess.run([sys.executable, "-I", TOOLS / "mmsys_suite.py", cls.root / "suite"],
                       check=True, capture_output=True)
        cls.wan = cls.root / "suite/wan"

    def replay(self, command, *args, expected=0, reason=None):
        result = subprocess.run([sys.executable, "-I", TOOLS / f"mmsys_{command}.py", *args,
                                 "--manifest", self.wan / "manifest.csv"], capture_output=True,
                                text=True)
        self.assertEqual(result.returncode, expected, result.stderr)
        if reason:
            self.assertIn(reason, result.stderr)
        return result.stdout

    def test_default_recording_reproduces_gaps_even_compared_with_itself(self):
        root = INPUT / "default-3820988b"
        for lane, count, missing, no_sharp in [
            ("wan", 75, 0, 62), ("office", 80, 8, 16), ("fps", 35, 0, 0),
        ]:
            source = root / f"{lane}.csv"
            with source.open() as stream:
                rows = list(csv.DictReader(stream))
            self.assertEqual(len(rows), count)
            self.assertEqual(sum(r["frames_shown"] == "0" for r in rows), missing)
            self.assertEqual(sum(r["sharp_ms"] == "NA" and r["action"] == "idle" for r in rows),
                             no_sharp)
            cmd = [sys.executable, "-I", TOOLS / "compare_desktop_metrics.py", source, source,
                   "--manifest", self.root / "suite" / lane / "manifest.csv", "--explain"]
            result = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(result.returncode, 2 if no_sharp else 0, result.stderr)
            if no_sharp:
                self.assertIn("invalid evidence", result.stderr)
            else:
                self.assertIn("relative PASS", result.stdout)

    def test_loss_layers_and_fixture_use_the_exact_startup_inputs(self):
        raw = INPUT / "wire24.csv"
        data = self.replay("startup_budget", raw, "--arm", "wire24")
        budget = self.root / "budget.csv"
        budget.write_text(data, encoding="utf8")
        output = self.replay("startup_loss", raw, "--arm", "wire24", "--budget", budget)
        rows = list(csv.DictReader(output.splitlines()))
        self.assertEqual(len(rows), 75)
        self.assertEqual(sum(int(r["passed"]) for r in rows), 34)
        self.assertEqual(sum(int(r["missing"]) for r in rows), 20)
        fixture = BENCH / "fixtures/8786b24ac08f10d7.world"
        source, = self.wan.glob("ms24-01694-*.world")
        self.assertEqual(source.read_bytes(), fixture.read_bytes())

    def test_more_three_second_passes_do_not_override_individual_regressions(self):
        output = self.replay("startup_compare", INPUT / "wire24.csv", INPUT / "cold24.csv",
                             "--before-arm", "wire24", "--after-arm", "cold24", expected=1)
        rows = list(csv.DictReader(output.splitlines()))
        self.assertEqual(len(rows), 75)
        self.assertEqual(sum(int(r["after_pass_3s"]) for r in rows), 35)
        self.assertEqual(sum(bool(r["regressions"]) for r in rows), 2)
        self.assertEqual(sum(int(r["failed"]) for r in rows), 66)

    def test_invalid_event_text_and_negative_deadlines_are_rejected(self):
        source = INPUT / "wire24.csv"
        self.replay("startup_budget", source, "--arm", "wire24", "--deadline-ms", "-1",
                    expected=2, reason="deadline")
        budget = self.root / "event-budget.csv"
        budget.write_text(self.replay("startup_budget", source, "--arm", "wire24"), encoding="utf8")
        bad = self.root / "bad-events.txt"
        bad.write_text("unexpected event\n")
        self.replay("startup_loss", source, "--arm", "wire24", "--budget", budget, "--events", bad,
                    expected=2, reason="invalid event")

    def test_truncated_manifest_and_reversed_deadline_window(self):
        budget = runpy.run_path(str(TOOLS / "mmsys_startup_budget.py"))
        envelope = runpy.run_path(str(TOOLS / "mmsys_first_envelope.py"))
        self.assertEqual(envelope["service"]([], 11, 10), (0, 0))
        broken = self.root / "truncated.csv"
        broken.write_text((self.wan / "manifest.csv").read_text().splitlines()[0] + "\n")
        with self.assertRaisesRegex(ValueError, "complete fixed"):
            list(budget["worlds"](broken))

    def test_no_pixels_without_delivery_and_no_false_zero_cost(self):
        check = runpy.run_path(str(TOOLS / "mmsys_startup_compare.py"))["checked"]
        with (INPUT / "wire24.csv").open() as source:
            rows = list(csv.DictReader(source))
        visible = next(r for r in rows if int(r["frames_shown"]))
        missing = next(r for r in rows if not int(r["frames_shown"]))
        for row, error in [
            (dict(missing, end_psnr="0"), "no picture"),
            (dict(visible, end_psnr="NaN"), "invalid end_psnr"),
            (dict(visible, sharp_ms="0"), "inconsistent first IDR"),
            (dict(visible, sent_datagram_bps="0", sent_datagram_bytes="0"), "without transmitted"),
        ]:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                check(row, "wire24", row["world_hash"])

    def modified(self, arm, *, extra_column=False):
        with (INPUT / f"{arm}.csv").open() as source:
            data = list(csv.DictReader(source))
        if extra_column:
            for row in data:
                row["extra"] = "unused"
        else:
            data.append(dict(data[0], name="unlisted-world"))
        path = self.root / f"{arm}-modified.csv"
        with path.open("w", newline="") as stream:
            writer = csv.DictWriter(stream, list(data[0]))
            writer.writeheader()
            writer.writerows(data)
        return path

    def test_additional_worlds_or_columns_are_not_silently_ignored(self):
        extra = self.modified("wire24")
        self.replay("startup_budget", extra, "--arm", "wire24", expected=2, reason="extra worlds")
        self.replay("first_envelope", self.modified("carry28"), expected=2, reason="extra measurements")
        flags = ("--before-arm", "wire24", "--after-arm", "cold24")
        self.replay("startup_compare", extra, INPUT / "cold24.csv", *flags, expected=2,
                    reason="extra worlds")
        self.replay("startup_compare", self.modified("wire24", extra_column=True),
                    INPUT / "cold24.csv", *flags, expected=2, reason="columns differ")

    def test_replay_distinguishes_impossible_transmissions_from_unresolved_misses(self):
        output = self.replay("first_envelope", INPUT / "carry28.csv")
        rows = csv.DictReader(output.splitlines())
        self.assertEqual(Counter((r["deadline_ms"], r["reason"]) for r in rows), {
            ("1000", "passed"): 29, ("1000", "raw_short"): 41, ("1000", "investigate"): 5,
            ("3000", "passed"): 52, ("3000", "raw_short"): 17, ("3000", "time_short"): 1,
            ("3000", "investigate"): 5,
        })


if __name__ == "__main__":
    unittest.main()
