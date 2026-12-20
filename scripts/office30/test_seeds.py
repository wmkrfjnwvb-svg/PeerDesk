import csv
import hashlib
import tempfile
import unittest
from collections import Counter
from pathlib import Path

from seeds import CASES, generate

HERE = Path(__file__).resolve().parent


def rows(path):
    with path.open(encoding="utf-8", newline="") as src:
        return list(csv.DictReader(src))


class SeedsTest(unittest.TestCase):
    def test_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "a", Path(tmp) / "b"
            generate(a)
            generate(b)
            self.assertEqual((a / "manifest.csv").read_bytes(), (b / "manifest.csv").read_bytes())
            with self.assertRaises(ValueError):
                generate(a)
            manifest = rows(a / "manifest.csv")
            self.assertEqual(len(manifest), 26)
            names = {r["name"] + ".world" for r in manifest}
            self.assertEqual(names, {p.name for p in (a / "worlds").iterdir()})
            bodies = set()
            for r in manifest:
                path = Path("worlds") / (r["name"] + ".world")
                data = (a / path).read_bytes()
                self.assertEqual(data, (b / path).read_bytes())
                self.assertEqual(r["sha256"], hashlib.sha256(data).hexdigest())
                lines = data.decode("ascii").splitlines()
                world = dict(line.split(" ", 1) for line in lines)
                self.assertEqual(len(lines), len(world))
                self.assertEqual(world.pop("name"), r["name"])
                self.assertEqual((world["codec"], world["fps"], world["policy"]), ("h264", "30", "office"))
                bodies.add(tuple(world.items()))
            self.assertEqual(len(bodies), len(manifest))

    def test_timing(self):
        for case in CASES:
            self.assertLessEqual(sum(n for _, n in case.phases), 210)
            self.assertEqual(case.phases[-1], ("idle", 96))
            visible = False
            for action, n in case.phases:
                self.assertIn(action, {"idle", "switching", "dragging", "scrolling", "pointer", "typing"})
                self.assertGreater(n, 0)
                if action == "switching":
                    self.assertFalse(visible)
                    visible = True
            if isinstance(case.network, tuple):
                times = [t for t, _ in case.network]
                self.assertEqual(times[0], 0)
                self.assertEqual(times, sorted(set(times)))
                self.assertLess(times[-1], sum(n for _, n in case.phases) * 33333)

    def test_index(self):
        index = rows(HERE / "seeds/index.csv")
        self.assertEqual(Counter(r["source"][0] for r in index), {"L": 581, "P": 585, "T": 1})
        self.assertEqual(len({r["source"] for r in index}), len(index))
        self.assertEqual(sum(int(r["copies"]) for r in index), 603 + 687 + 1)
        self.assertEqual(sum(int(r["samples"]) for r in index), 811793 + 830594 + 112942 + 239)
        self.assertEqual({p for r in index for p in r["all_packs"].split()}, {f"A{i:02}" for i in range(1, 18)})
        self.assertFalse(any(r["first"] == "A14" for r in index))
        legacy = rows(HERE / "seeds/legacy.csv")
        self.assertEqual((len(legacy), sum(int(r["copies"]) for r in legacy)), (36, 43))
        extra = rows(HERE / "seeds/extra.csv")
        self.assertEqual(len(extra), 16)
        for row in index + legacy + extra:
            self.assertLessEqual(set(row["cases"].split()), {c.name for c in CASES})
            self.assertNotIn(None, row)
            self.assertIsNotNone(row["cases"])


if __name__ == "__main__":
    unittest.main()
