"""Offline CLI tests. Run with python3 -I scripts/test_mmsys_worlds.py."""
import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("mmsys_worlds.py")
CASES = """case,call_id,kind,band,focus,start_step,steps,split,extra
ms24-00098,00098,stable,1-2m,start,0,100,dev,more
ms24-00099,00099,loss,1-2m,start,0,100,dev,more
ms24-00100,00100,loss,1-2m,start,0,100,holdout,more
"""
LINKS = """case,at_ms,rate_bps,loss_permille
ms24-00098,0,1200123,7
ms24-00098,120,0,0
ms24-00098,180,1400000,2
ms24-00098,4020,2000000,1000
ms24-00099,0,500000,10
ms24-00099,60,500000,20
ms24-00099,180,500000,50
ms24-00100,0,600000,4
"""


def world(path):
    return dict(line.split(" ", 1) for line in path.read_text().splitlines()
                if line and not line.startswith("#"))


class WorldTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "cases.csv").write_text(CASES)
        (self.root / "links.csv").write_text(LINKS)

    def generate(self, *args, out="worlds", error=None):
        folder = self.root / out
        result = subprocess.run([sys.executable, "-I", str(SCRIPT), "--catalog", ".",
                                 "--out", out, *args], cwd=self.root,
                                capture_output=True, text=True)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        with (folder / "manifest.csv").open(newline="") as f:
            rows = list(csv.DictReader(f))
        self.assertEqual(len(rows), len(list(folder.glob("*.world"))))
        for row in rows:
            self.assertEqual(row["file"], row["name"] + ".world")
            self.assertEqual(world(folder / row["file"])["name"], row["name"])
        return rows

    def test_service_clock_varies_independently_of_capacity_and_source(self):
        base = ("--cases", "ms24-00098", "--seconds", "2", "--workload", "scroll",
                "--target-fps", "144", "--fps", "144", "--encode-us", "10000")
        rows = self.generate(*base, "--decode-us", "2000,20000")
        self.assertEqual([r["decode_us"] for r in rows], ["2000", "20000"])
        old, = self.generate(*base, out="legacy")
        self.assertNotIn("decode_us", old)
        reference = world(self.root / "legacy" / old["file"])
        self.assertEqual(reference["phase.0"], "action=scrolling frames=288")
        for row in rows:
            case = world(self.root / "worlds" / row["file"])
            self.assertEqual(case.pop("decode_time"), "model/" + row["decode_us"])
            self.assertEqual(case.pop("name"), old["name"] + "-dec" + row["decode_us"])
            self.assertEqual(case, {k: v for k, v in reference.items() if k != "name"})
        for value in ("0", "1000001", "-1"):
            self.generate(*base, "--decode-us", value, out="invalid", error="decode-us")

    def test_desktop_settings_leave_source_work_and_legacy_files_intact(self):
        base = ("--pressure-mbps", "20", "--fps", "360", "--workload", "motion", "--seconds", "1")
        old, = self.generate(*base, out="old")
        path = self.root / "old" / old["file"]
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(),
                         "4fe5ed75ebf0274dfae83458d18e3c54a005b50bd6b14bff274c7c18a79593bb")
        self.assertEqual(hashlib.sha256(path.with_name("manifest.csv").read_bytes()).hexdigest(),
                         "a896377dc27a05c1e066dcd52d598dc6eeafed7d826fc6523b120c924d6d3d66")
        single, = self.generate(*base, "--quality", "hd", out="single")
        self.assertEqual((single["target_fps"], single["quality"], single["usage_mode"]),
                         ("auto", "hd", "everyday"))
        rows = self.generate(*base, "--target-fps", "auto,30,60,144,240,360",
                             "--quality", "auto,smooth,hd,ultra,original",
                             "--usage-mode", "everyday,design")
        self.assertEqual(len(rows), 60)
        self.assertEqual(len({r["name"] for r in rows}), 60)
        for r in rows:
            self.assertNotEqual(r["name"], old["name"])
            w = world(self.root / "worlds" / r["file"])
            self.assertEqual(w["policy"], "desktop")
            for field in ["target_fps", "quality", "usage_mode"]:
                self.assertEqual(w[field], r[field])
            for field in ["fps", "phases", "phase.0", "link.0", "seed", "max_bps"]:
                self.assertEqual(w[field], world(path)[field])
        for flag, bad in [("--target-fps", "120"), ("--quality", "lossless"), ("--usage-mode", "game")]:
            self.generate(*base, flag, bad, out="bad", error=flag)

    def test_matrix_preserves_profiles_and_clocks(self):
        args = ("--cases", "ms24-00098", "--fps", "30,60,144,240,360",
                "--rtt-ms", "51,180", "--sizes", "1280x720,1920x1080",
                "--seed", "3", "--workload", "startup,office,motion",
                "--encode-us", "7000", "--seconds", "4", "--max-bps", "9000000")
        rows = self.generate(*args)
        self.assertEqual(len(rows), 60)
        for row in rows:
            self.assertEqual((row["source"], row["split"]), ("mmsys24", "dev"))
            self.assertEqual(row["capacity_case"], row["loss_case"])
            w = world(self.root / "worlds" / row["file"])
            self.assertEqual((w["codec"], w["estimator"]), ("h264", "frame-v1"))
            self.assertEqual(w["encode_time"], "openh264-office/7000")
            self.assertEqual((w["seed"], w["max_bps"]), ("3", "9000000"))
            self.assertEqual((w["width"], w["height"]), (row["width"], row["height"]))
            self.assertEqual(w["fps"], row["source_fps"])
            self.assertEqual(w["phases"], row["phases"])
            actions = {"office": ["idle", "typing", "scrolling", "dragging"],
                       "startup": ["idle"], "motion": ["video"]}[row["workload"]]
            self.assertEqual(len(actions), int(w["phases"]))
            for i, action in enumerate(actions):
                frames = int(w["fps"]) * 4 // len(actions)
                self.assertEqual(w[f"phase.{i}"], f"action={action} frames={frames}")
            self.assertEqual(w["links"], "3")
            self.assertIn(f"delay_us={int(row['rtt_ms']) * 500} ", w["link.0"])
            self.assertIn("loss_permille=7 rate_bps=1200123 ", w["link.0"])
            self.assertIn("at=120000 ", w["link.1"])
            self.assertIn("up=0 ", w["link.1"])
            self.assertIn("up=1 ", w["link.2"])
        self.assertEqual(rows, self.generate(*args, out="another"))
        for path in (self.root / "worlds").iterdir():
            self.assertEqual(path.read_bytes(), (self.root / "another" / path.name).read_bytes())

    def test_synthetic_mixes_merge_changes_without_scaling(self):
        rows = self.generate("--mix", "ms24-00098+ms24-00099")
        self.assertEqual(len(rows), 1)
        row = rows[0]
        self.assertEqual((row["source"], row["capacity_case"], row["loss_case"]),
                         ("synthetic-mix", "ms24-00098", "ms24-00099"))
        w = world(self.root / "worlds" / row["file"])
        expected = [(0, 1200123, 10), (60000, 1200123, 20),
                    (120000, 0, 20), (180000, 1400000, 50)]
        self.assertEqual(w["links"], "4")
        for i, (at, rate, loss) in enumerate(expected):
            self.assertIn(f"at={at} ", w[f"link.{i}"])
            self.assertIn(f"loss_permille={loss} rate_bps={rate} ", w[f"link.{i}"])

    def test_pressure_can_run_without_catalog(self):
        rates = [20, 50, 100, 300, 1000]
        rows = self.generate("--pressure-mbps", "20,50,100,300,1000", "--catalog", "missing")
        self.assertEqual(len(rows), len(rates))
        for row, rate in zip(rows, rates):
            self.assertEqual(row["source"], "synthetic-pressure")
            w = world(self.root / "worlds" / row["file"])
            self.assertIn("synthetic-pressure", w["name"])
            self.assertEqual(w["links"], "1")
            self.assertIn(f"loss_permille=0 rate_bps={rate * 1000000} ", w["link.0"])
            self.assertEqual(w["max_bps"], "30000000")

    def test_bad_input_creates_no_worlds(self):
        for args, reason in [
            (("--cases", "ms24-00123"), "unknown"),
            (("--cases", "ms24-00098", "--seconds", "7"), "duration"),
            (("--mix", "ms24-00098+ms24-00100"), "split"),
            (("--mix", "ms24-00098+ms24-00098"), "different"),
            (("--cases", "all", "--fps", "0"), "fps"),
            (("--cases", "all", "--sizes", "1279x720"), "size"),
            (("--cases", "all", "--sizes", "318x240"), "size"),
            (("--cases", "all", "--sizes", "320x238"), "size"),
            (("--cases", "all", "--seed", "1,01"), "duplicate"),
            (("--cases", "all", "--seed", ",".join(map(str, range(1, 1501)))), "4096"),
        ]:
            with self.subTest(args=args):
                self.generate(*args, error=reason)
                self.assertFalse((self.root / "worlds").exists())

    def test_bad_time_grid_or_loss(self):
        for change in ["1,0,0", "0,0,0", "120,0,1001", "120,-1,0", "6000,0,0"]:
            (self.root / "links.csv").write_text(LINKS.replace("120,0,0", change))
            self.generate("--cases", "all", error="ms24-00098")
        (self.root / "links.csv").write_text(LINKS.replace("0,1200123", "60,1200123"))
        self.generate("--cases", "all", error="ms24-00098")

    def test_rejects_malformed_catalog_inputs(self):
        bad_cases = [
            ("case,steps,split\nms24-00098,100,dev\nms24-00098,100,dev\n", "duplicate case"),
            ("case,steps,split\nms24-00098,100,bad/split\n", "invalid split"),
            ("case,steps,split\nms24-00098,100,dev,extra\n", "wrong number of fields"),
        ]
        for content, reason in bad_cases:
            with self.subTest(reason=reason):
                (self.root / "cases.csv").write_text(content)
                self.generate("--cases", "all", error=reason)
        (self.root / "cases.csv").write_text(CASES)
        (self.root / "links.csv").write_text(
            "case,at_ms,rate_bps,loss_permille\nms24-00099,0,500000,10\n")
        self.generate("--cases", "all", error="missing links")

    def test_rejects_bad_options_and_csv_header(self):
        for args, reason in [
            (("--cases", "ms24-00098", "--sizes", "wide"), "invalid size"),
            (("--cases", "ms24-00098", "--workload", "unknown"), "workload"),
            (("--workload", "office"), "select --cases"),
        ]:
            with self.subTest(args=args):
                self.generate(*args, error=reason)
        (self.root / "cases.csv").write_text("case,steps,split,split\n")
        self.generate("--cases", "all", error="distinct columns")

    def test_union_and_no_stale_files(self):
        rows = self.generate("--cases", "all", "--pressure-mbps", "20")
        self.assertEqual(len(rows), 4)
        self.generate("--cases", "all", error="exists")
        self.assertEqual(len(list((self.root / "worlds").glob("*.world"))), 4)

    def test_duration_and_delay_have_distinct_names(self):
        names = set()
        for seconds in (4, 5):
            folder = f"out-{seconds}"
            rows = self.generate("--cases", "ms24-00098", "--encode-us", "0,7000",
                                 "--seconds", str(seconds), out=folder)
            self.assertEqual(len(rows), 2)
            for row in rows:
                names.add(row["name"])
                w = world(self.root / folder / row["file"])
                self.assertEqual(w["links"], "3" if seconds == 4 else "4")
                self.assertEqual("encode_time" in w, row["encode_us"] != "0")
                frames = sum(int(value.split("frames=")[1]) for key, value in w.items()
                             if key.startswith("phase."))
                self.assertEqual(frames, 30 * seconds)
        self.assertEqual(len(names), 4)


if __name__ == "__main__":
    unittest.main()
