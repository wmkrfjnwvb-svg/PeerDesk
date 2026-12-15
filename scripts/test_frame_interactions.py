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

    def test_shift_truncated_actions_without_changing_the_link_or_the_end(self):
        with tempfile.TemporaryDirectory() as temp:
            original, shifted = (Path(temp) / name for name in ("before", "after"))
            cmd = [sys.executable, "-I", SCRIPTS / "frame_interactions.py"]
            subprocess.run([*cmd, original], check=True)
            subprocess.run([*cmd, shifted, "--shift-actions"], check=True)
            with (shifted / "manifest.csv").open() as manifest:
                rows = list(csv.DictReader(manifest))
            self.assertEqual(len(rows), 24)
            self.assertEqual({int(r["start_frame"]) for r in rows}, {281, 283, 287, 289})
            for r in rows:
                world = shifted / r["file"]
                text = world.read_text().splitlines()
                case = world.name.split("-startup-")[0]
                ref = original / f"{case}__pre-drop-frame__{r['action']}.world"
                def settings(lines):
                    return [s for s in lines if not s.startswith(("name ", "phase."))]
                self.assertEqual(settings(text), settings(ref.read_text().splitlines()))
                self.assertEqual(int(r["start_frame"]) + int(r["action_frames"]), 300)
                self.assertIn(f"phase.0 action=idle frames={r['start_frame']}", text)
                self.assertIn(f"phase.1 action={r['action']} frames={r['action_frames']}", text)
            self.assertNotEqual(subprocess.run(
                [*cmd, Path(temp) / "wrong", "--shift-actions", "--observe-tail"],
                capture_output=True).returncode, 0)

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
