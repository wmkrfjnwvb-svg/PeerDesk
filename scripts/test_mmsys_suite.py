"""The standard suite must reproduce the original exports without any private inputs."""
import csv
import gzip
import hashlib
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, call, patch

SCRIPT = Path(__file__).with_name("mmsys_suite.py")
BANK = SCRIPT.parent.parent / "crates/e2e/traces/mmsys24/dev"


class SuiteTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name) / "suite"

    def test_original_worlds_and_manifests_match_byte_for_byte(self):
        cmd = [sys.executable, "-I", SCRIPT, self.out]
        subprocess.run(cmd, check=True, capture_output=True)
        counts = {}
        for lane in ("wan", "office", "fps"):
            folder = self.out / lane
            with (folder / "manifest.csv").open() as file:
                rows = list(csv.DictReader(file))
            self.assertEqual({r["file"] for r in rows}, {p.name for p in folder.glob("*.world")})
            self.assertFalse(any(r["split"] == "holdout" for r in rows))
            counts[lane] = len(rows), sum(int(r["phases"]) for r in rows)
        self.assertEqual(counts, {"wan": (75, 75), "office": (20, 80), "fps": (35, 35)})
        self.assertNotEqual(subprocess.run(cmd, capture_output=True).returncode, 0)
        suite = runpy.run_path(str(SCRIPT))
        (self.out / "wan/manifest.csv").write_text("changed")
        with self.assertRaisesRegex(ValueError, "wan"):
            suite["verify"](self.out / "wan")

    def test_dev_excerpts_are_pinned_and_contain_only_development_windows(self):
        expected = {
            "cases.csv.gz": "9c06c525fba9ac3f378fd5f1bfabf667bfcc06ce4e5554327ddc1d73a7e438d0",
            "links.csv.gz": "ee30d1042cdebf663b76f29833361aae61e38368b348b3c717d5d821fbc89afe",
        }
        for name, digest in expected.items():
            with gzip.open(BANK / name) as stream:
                self.assertEqual(hashlib.sha256(stream.read()).hexdigest(), digest)
        with gzip.open(BANK / "cases.csv.gz", "rt") as f:
            rows = list(csv.DictReader(f))
        self.assertEqual(len(rows), 6716)
        self.assertEqual(len({r["case"] for r in rows}), 6716)
        self.assertEqual({r["split"] for r in rows}, {"dev"})

    def test_comparison_requires_measurement_before_creating_directories(self):
        result = subprocess.run([sys.executable, "-I", SCRIPT, self.out, "--against", self.out.parent],
                                text=True, capture_output=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("--against requires --metrics", result.stderr)
        self.assertFalse(self.out.exists())

    def test_missing_baseline_or_self_comparison_fails_before_encoding(self):
        for prior in (self.out, self.out.parent):
            result = subprocess.run([sys.executable, "-I", SCRIPT, self.out, "--metrics", "never-run",
                                     "--against", prior], text=True, capture_output=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn("previous", result.stderr)
            self.assertFalse(self.out.exists())

    def test_cli_measures_each_lane_and_returns_the_comparison_status(self):
        main = runpy.run_path(str(SCRIPT))["main"]
        for lane in ("wan", "office", "fps"):
            (self.out.parent / f"{lane}.csv").write_text("input")
        metrics = self.out.parent / "desktop_metrics"
        args = [str(SCRIPT), str(self.out), "--metrics", str(metrics), "--against", str(self.out.parent)]
        measure = Mock()
        compare = Mock(return_value=1)
        with patch.dict(main.__globals__, generate=Mock(), measure=measure, compare=compare), \
                patch("sys.argv", args):
            self.assertEqual(main(), 1)
        self.assertEqual(measure.call_args_list, [call(self.out / lane, metrics.resolve())
                                                 for lane in ("wan", "office", "fps")])
        compare.assert_called_once_with(self.out, self.out.parent)

    def test_comparisons_check_all_lanes_and_propagate_the_strictest_exit_code(self):
        suite = runpy.run_path(str(SCRIPT))
        with patch("subprocess.run") as run:
            run.side_effect = [subprocess.CompletedProcess([], code) for code in (1, 2, 0)]
            self.assertEqual(suite["compare"](self.out, self.out.parent), 2)
            self.assertEqual(run.call_count, 3)
            self.assertEqual(["--startup" in c.args[0] for c in run.call_args_list],
                             [True, False, False])
            for call in run.call_args_list:
                self.assertIn("--manifest", call.args[0])
                self.assertIn("--explain", call.args[0])

    def test_failed_measurement_is_never_published_as_a_finished_csv(self):
        suite = runpy.run_path(str(SCRIPT))
        folder = self.out / "wan"
        folder.mkdir(parents=True)
        (folder / "test.world").touch()
        with patch("subprocess.run", side_effect=subprocess.CalledProcessError(1, [])):
            with self.assertRaises(subprocess.CalledProcessError):
                suite["measure"](folder, Path("desktop_metrics"))
        self.assertFalse((self.out / "wan.csv").exists())
        with patch("subprocess.run") as run:
            suite["measure"](folder, Path("desktop_metrics"))
            self.assertTrue(run.call_args.kwargs["check"])
        self.assertTrue((self.out / "wan.csv").exists())


if __name__ == "__main__":
    unittest.main()
