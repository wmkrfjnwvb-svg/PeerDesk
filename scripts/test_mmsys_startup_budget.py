"""Offline checks for integer integration and frozen startup world identity."""
import csv
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("mmsys_startup_budget.py")
GENERATOR = SCRIPT.with_name("mmsys_worlds.py")
INDEX = SCRIPT.parents[1] / "crates/e2e/bench/mmsys-startup/worlds.csv"


class TestBudget(unittest.TestCase):
    def test_integer_integration_clips_both_ends_and_floors_only_once(self):
        capacity = runpy.run_path(str(SCRIPT))["capacity"]
        self.assertEqual(capacity([(0, 4000, 0), (1, 4000, 500)], 0, 2000), 1)
        self.assertEqual(capacity([(0, 8000, 0), (10, 0, 0), (20, 16000, 0)], 5000, 23000), 11)
        self.assertEqual(capacity([(0, 7999999, 1000)], 0, 1), 0)
        self.assertEqual(capacity([(0, 8000000, 1000)], 0, 1), 1)
        self.assertEqual(capacity([(0, 8000000, 0)], 42, 42), 0)

    def test_full_precision_deadline_and_picture_gate(self):
        tool = runpy.run_path(str(SCRIPT))
        row = dict(tool["FIXED"], name="boundary", first_flight="retry24", world_hash="exact",
                   frames_shown="1", first_picture_ms="3000", first_shown_psnr="38",
                   sharp_ms="3000", blurry_ms="499.999", session_bad="0")

        def measured(**overrides):
            return tool["measurement"](dict(row, **overrides), "retry24", "exact", 3000)

        self.assertEqual(measured(), (True, False))
        for change in [dict(first_picture_ms="3000.0001", sharp_ms="3000.0001"),
                       dict(first_shown_psnr="37.999999999999999999"),
                       dict(blurry_ms="500"), dict(sharp_ms="3000.1"), dict(session_bad="1")]:
            self.assertEqual(measured(**change), (False, False))
        with self.assertRaises(ValueError):
            measured(first_shown_psnr="NaN")

    def test_frozen_worlds_and_mixed_arms(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wan = root / "wan"
            subprocess.run([sys.executable, "-I", GENERATOR, "--cases", "all", "--out", wan,
                            "--workload", "startup", "--rtt-ms", "180", "--sizes", "1440x900",
                            "--seconds", "10", "--fps", "30", "--encode-us", "150000"],
                           check=True, capture_output=True)
            with INDEX.open() as f:
                hashes = {r["case"]: r["world_hash"] for r in csv.DictReader(f)}
            manifest = wan / "manifest.csv"
            with manifest.open() as f:
                plan = list(csv.DictReader(f))
            # Dummy observations only exercise input validation and missing-picture accounting.
            rows = [dict(world_hash=hashes[p["capacity_case"]], name=p["name"], first_flight="retry24",
                         seed=1, codec="h264", width=1440, height=900, phase=1, phase_count=1, action="idle",
                         requested_source_fps=30, source_frames=300, duration_us=9999900, frames_shown=0,
                         first_picture_ms="NA", first_shown_psnr="NA", sharp_ms="NA", blurry_ms="NA",
                         session_bad=0) for p in plan]

            def run(data, success=False):
                metrics = root / "metrics.csv"
                with metrics.open("w", newline="") as f:
                    writer = csv.DictWriter(f, rows[0])
                    writer.writeheader()
                    writer.writerows(data)
                p = subprocess.run([sys.executable, "-I", SCRIPT, metrics, "--manifest", manifest,
                                    "--arm", "retry24"], text=True, capture_output=True)
                self.assertEqual(p.returncode, 0 if success else 2, p.stderr)
                if not success:
                    self.assertFalse(p.stdout)
                return list(csv.DictReader(io.StringIO(p.stdout)))

            output = run(reversed(rows), True)
            self.assertEqual(len(output), 75)
            self.assertEqual(sum(int(r["missing"]) for r in output), 75)
            self.assertEqual(sum(int(r["insufficient"]) for r in output), 39)
            run(rows[:-1])
            run([rows[1], *rows[1:]])
            for override in [dict(first_flight="cabac24"), dict(world_hash=rows[1]["world_hash"]),
                             dict(first_picture_ms="2"), dict(source_frames=299), dict(seed=2)]:
                run([dict(rows[0], **override), *rows[1:]])
            with (wan / plan[0]["file"]).open("ab") as f:
                f.write(b"# changed world\n")
            run(rows)
            manifest.write_text(manifest.read_text().replace(",mmsys24,", ",synthetic-mix,", 1))
            run(rows)


if __name__ == "__main__":
    unittest.main()
