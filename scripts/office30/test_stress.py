import csv
import hashlib
import tempfile
import unittest
from pathlib import Path

import seeds
import stress


def parse(data):
    return dict(line.split(" ", 1) for line in data.splitlines())


class StressTest(unittest.TestCase):
    def test_worlds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stress.generate(root)
            with self.assertRaises(ValueError):
                stress.generate(root)
            with (root / "manifest.csv").open(encoding="utf-8", newline="") as f:
                rows = list(csv.DictReader(f))
            self.assertEqual(len(rows), 8)
            self.assertEqual(list(rows[0]), ["name", "kind", "issue", "sources", "frames", "fps", "seed", "sha256"])
            self.assertEqual({p.name for p in (root / "worlds").iterdir()},
                             {r["name"] + ".world" for r in rows})
            self.assertFalse({r["name"] for r in rows} & {"hist-" + c.name for c in seeds.CASES})
            for r in rows:
                body = (root / "worlds" / (r["name"] + ".world")).read_bytes()
                self.assertEqual(hashlib.sha256(body).hexdigest(), r["sha256"])
                world = parse(body.decode("ascii"))
                self.assertEqual((world["fps"], r["fps"], world["codec"]), ("60", "60", "h264"))
                self.assertEqual(world["name"], r["name"])
                self.assertEqual(world["seed"], r["seed"])
                frames = 0
                for i in range(int(world["phases"])):
                    action, count = world[f"phase.{i}"].split(" frames=")
                    self.assertIn(action, {"action=idle", "action=scrolling", "action=dragging", "action=switching"})
                    frames += int(count)
                self.assertEqual(frames, int(r["frames"]))

    def test_duration_pairs(self):
        cases = {c.name: c for c in stress.CASES}
        for key in ("work", "lan", "wan", "step", "loss"):
            old = parse(stress.BASE[key].render())
            new = parse(stress.render(cases[key], "stress60-" + key).decode("ascii"))
            old.update(name="stress60-" + key, fps="60")
            for i in range(int(old["phases"])):
                k = f"phase.{i}"
                prefix, count = old[k].rsplit("=", 1)
                old[k] = prefix + "=" + str(int(count) * 2)
            self.assertEqual(old, new)

    def test_sustained_pressure(self):
        cases = {c.name: c for c in stress.CASES}
        recovery = cases["recovery"]
        self.assertEqual(recovery.network, seeds.STEP)
        self.assertEqual(recovery.phases[-1], ("idle", 192))
        motion = recovery.phases[:-1]
        self.assertEqual({a for a, _ in motion}, {"dragging", "scrolling"})
        self.assertGreaterEqual(sum(n for _, n in motion) * 16666 - recovery.network[-1][0], 3000000)
        for ms in (40, 67):
            case = cases[f"decode-{ms}"]
            self.assertEqual(case.decode, ms * 1000)
            self.assertEqual(case.network, seeds.LAN)
            self.assertEqual(sum(n for _, n in case.phases), 900)
            self.assertEqual({a for a, _ in case.phases}, {"dragging", "scrolling"})
            self.assertIn(f"decode_time fixed/{ms * 1000}\n", case.render())


if __name__ == "__main__":
    unittest.main()
