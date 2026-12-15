"""从旧版反例重建动作序列，固定输入身份与期末截断。"""
import csv
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent


class Interactions(unittest.TestCase):
    def test_observe_truncated_actions_without_lengthening_the_motion(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "tail"
            subprocess.run([sys.executable, "-I", SCRIPTS / "frame_interactions.py",
                            root, "--observe-tail"], check=True)
            paths = sorted(root.glob("*.world"))
            self.assertEqual(len(paths), 6)
            for path in paths:
                lines = path.read_text().splitlines()
                phases = [line for line in lines if line.startswith("phase.")]
                self.assertEqual(phases[-1], "phase.2 action=idle frames=90")
                self.assertEqual(sum(int(s.rsplit("=", 1)[1]) for s in phases), 390)
                self.assertLess(int(phases[1].rsplit("=", 1)[1]), 30)

    def test_rebuild(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "actions"
            cmd = [sys.executable, "-I", SCRIPTS / "frame_interactions.py", root]
            subprocess.run(cmd, check=True)
            paths = sorted(root.glob("*.world"))
            self.assertEqual(len(paths), 45)
            with (root / "manifest.csv").open(newline="") as f:
                manifest = list(csv.DictReader(f))
            self.assertEqual(sorted(r["file"] for r in manifest), [p.name for p in paths])
            self.assertEqual(sum(int(r["action_frames"]) < 30 for r in manifest), 6)
            for p in paths:
                lines = p.read_text().splitlines()
                phases = [line for line in lines if line.startswith("phase.")]
                self.assertEqual(sum(int(s.rsplit("=", 1)[1]) for s in phases), 300)
                self.assertIn("codec h264", lines)
                self.assertIn("fps 30", lines)
            self.assertIn("phase.0 action=idle frames=139",
                          (root / "ms24-07304__first36-next-frame__scrolling.world").read_text())
            self.assertIn("phase.0 action=idle frames=58",
                          (root / "q0635__pre-drop-frame__dragging.world").read_text())
            before = paths[0].read_bytes()
            self.assertNotEqual(subprocess.run(cmd, capture_output=True).returncode, 0)
            self.assertEqual(paths[0].read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
