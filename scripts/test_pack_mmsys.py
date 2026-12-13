"""Offline tests. Run with python3 -I scripts/test_pack_mmsys.py."""
import contextlib
import hashlib
import io
import runpy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

SCRIPT = Path(__file__).with_name("pack_mmsys.py")


class ExportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.data = self.root / "emulated_dataset"
        self.data.mkdir()
        for n in range(3):
            with ZipFile(self.archive(n), "w", ZIP_DEFLATED) as z:
                z.writestr("README.txt", "not a trace")
                for i in range(7):
                    z.writestr(f"nested/{i}.json", json.dumps({
                        "true_capacity": [i, 0, 200.5, float("nan")],
                        "true_loss_rate": [None, 0, 1.5, 100],
                        "observations": [[111]],
                    }))

    def archive(self, n):
        return self.data / f"emulated_dataset_chunk_{n}.zip"

    def run_script(self, *args, ok=True):
        result = subprocess.run([sys.executable, "-I", str(SCRIPT), ".", *args],
                                cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        return result.stderr

    def records(self, path):
        with ZipFile(path) as z:
            self.assertIsNone(z.testzip())
            self.assertIn(b"CC BY 4.0", z.read("NOTICE.txt"))
            return [json.loads(z.read(name)) for name in z.namelist() if name.endswith(".json")]

    def test_english_scripts_and_help(self):
        for path in [SCRIPT, SCRIPT.with_name("upload_mmsys.sh")]:
            self.assertTrue(path.read_bytes().isascii(), path)
        help_text = subprocess.check_output([sys.executable, "-I", str(SCRIPT), "--help"])
        self.assertIn(b"sample", help_text)
        self.assertTrue(help_text.isascii())

    def test_preview_and_full(self):
        self.run_script()
        folder = self.root / "mmsys-export"
        preview = self.records(folder / "mmsys-sample.zip")
        self.assertEqual(len(preview), 15)
        full = [row for path in folder.glob("mmsys-part-*.zip") for row in self.records(path)]
        self.assertEqual(len(full), 21)
        self.assertTrue(all(row in full for row in preview))
        for row in full:
            with ZipFile(self.data / row["archive"]) as z:
                raw = z.read(row["member"])
            self.assertEqual(hashlib.sha256(raw).hexdigest(), row["sha256"])
            i = int(Path(row["member"]).stem)
            self.assertEqual(row["true_capacity"], [i, 0, 200.5, None])
            self.assertEqual(row["true_loss_rate"], [None, 0, 1.5, 100])
            self.assertNotIn("observations", row)
        for line in (folder / "SHA256SUMS.txt").read_text().splitlines():
            sha, name = line.split()
            self.assertEqual(hashlib.sha256((folder / name).read_bytes()).hexdigest(), sha)

    def test_preview_only_and_rerun_do_not_overwrite(self):
        self.run_script("--sample-only")
        self.run_script("--sample-only")
        samples = sorted(self.root.glob("mmsys-export*/mmsys-sample.zip"))
        self.assertEqual(len(samples), 2)
        self.assertEqual(samples[0].read_bytes(), samples[1].read_bytes())
        self.assertFalse(list(self.root.glob("mmsys-export*/mmsys-part*")))

    def test_parts_are_independent_and_boundaries_do_not_drop_calls(self):
        script = runpy.run_path(str(SCRIPT))
        run_export = script["export"]
        run_export.__globals__["LIMIT"] = 6500
        with contextlib.redirect_stdout(io.StringIO()):
            archives = [(self.archive(n), script["inspect_archive"](self.archive(n))) for n in range(3)]
            self.assertEqual(run_export(self.root, archives, False), 21)
        parts = sorted(self.root.glob("mmsys-part-*.zip"))
        self.assertGreater(len(parts), 1)
        calls = [(r["archive"], r["member"]) for p in parts for r in self.records(p)]
        self.assertEqual(len(set(calls)), 21)
        self.assertTrue(all(p.stat().st_size <= 6500 for p in parts))

    def test_missing_and_broken_archives(self):
        self.archive(1).unlink()
        self.assertIn(self.archive(1).name, self.run_script(ok=False))
        self.archive(1).write_bytes(b"HTTP 403")
        self.assertIn(self.archive(1).name, self.run_script(ok=False))
        self.assertFalse(list(self.root.glob("mmsys-export*/mmsys-sample.zip")))

    def test_bad_series_are_never_truncated_or_invented(self):
        for cap, loss in [([1, 2], [0]), ([False], [0]), ([], []), (["unknown"], [0])]:
            with ZipFile(self.archive(0), "w") as z:
                z.writestr("../bad.json", json.dumps(dict(true_capacity=cap, true_loss_rate=loss)))
            self.assertIn("bad.json", self.run_script(ok=False))
        self.assertFalse((self.root / "bad.json").exists())
        self.assertFalse(list(self.root.glob("mmsys-export*/mmsys-sample.zip")))


if __name__ == "__main__":
    unittest.main()
