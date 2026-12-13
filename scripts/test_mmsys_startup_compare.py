"""Exercise paired startup evidence with generated fixtures, no private replay data."""
import csv
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("mmsys_startup_compare.py")


class Compare(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        wan = cls.root / "worlds"
        cls.manifest = wan / "manifest.csv"
        subprocess.run([sys.executable, "-I", SCRIPT.with_name("mmsys_worlds.py"), "--cases", "all",
                        "--out", wan, "--workload", "startup", "--rtt-ms", "180", "--sizes", "1440x900",
                        "--seconds", "10", "--fps", "30", "--encode-us", "150000"],
                       check=True, capture_output=True)
        budget = runpy.run_path(str(SCRIPT.with_name("mmsys_startup_budget.py")))
        cls.rows = [dict(budget["FIXED"], name=name, world_hash=h, first_flight="wire24",
                         frames_shown=1, displayed_fps=1e6/9999900, sent_datagram_bytes=250000,
                         sent_datagram_bps=250000*8e6/9999900, first_picture_ms=999, first_shown_psnr=39,
                         sharp_ms=999, blurry_ms=0, shown_psnr_p10=39, shown_psnr_p50=39, end_psnr=39,
                         capture_to_display_p50_ms=999, capture_to_display_p95_ms=999, max_wait_ms=0,
                         freezes=0, session_bad=0) for name, h, _, _ in budget["worlds"](cls.manifest)]

    def compare(self, code, *, before=None, after=None, data=None, arms=("wire24", "cold24")):
        old = [dict(r, first_flight=arms[0]) for r in self.rows]
        old[0].update(before or {})
        new = [dict(r, first_flight=arms[1]) for r in self.rows]
        new[0].update(after or {})
        paths = [self.root / "old.csv", self.root / "new.csv"]
        for path, rows in zip(paths, [old, data if data is not None else reversed(new)]):
            with path.open("w", newline="") as f:
                writer = csv.DictWriter(f, self.rows[0])
                writer.writeheader()
                writer.writerows(rows)
        result = subprocess.run([sys.executable, "-I", SCRIPT, *paths, "--manifest", self.manifest,
                                 "--before-arm", arms[0], "--after-arm", arms[1]],
                                text=True, capture_output=True)
        self.assertEqual(result.returncode, code, result.stderr)
        if code == 2:
            self.assertFalse(result.stdout)
            self.assertIn("invalid evidence", result.stderr)
            return None
        rows = list(csv.DictReader(io.StringIO(result.stdout)))
        self.assertEqual([r["world_hash"] for r in rows], [r["world_hash"] for r in self.rows])
        return rows[0]

    def test_rows_hold_the_same_payload_across_different_training_policies(self):
        budget = runpy.run_path(str(SCRIPT.with_name("mmsys_startup_budget.py")))
        for arm in ("short-rows", "short-progress", "arrival-progress", "calibrated-wide", "calibrated-rows", "bounded-progress", "fresh-progress"):
            # 38 original packets. Remove the transport and fragment headers from each.
            self.assertEqual(budget["IDR_BYTES"][arm], 44787 - 38 * (20 + 12))
            self.compare(0, arms=("arrival-rows", arm))
        self.compare(2, after=dict(first_flight="short-progress"), arms=("arrival-rows", "arrival-progress"))

    def test_pair_by_pinned_world_and_gate_each_cost_independently(self):
        same = self.compare(0)
        self.assertEqual((same["failed"], same["changed_fields"]), ("0", ""))
        row = self.compare(1, after=dict(first_picture_ms=900, sharp_ms=900, first_shown_psnr="38.99999999999999999",
                                         sent_datagram_bytes=250001, sent_datagram_bps=250001*8e6/9999900))
        self.assertEqual(row["delta_first_picture_ms"], "-99")
        self.assertEqual(row["delta_sent_datagram_bytes"], "1")
        self.assertEqual(row["worse_first_shown_psnr"], "1")
        self.assertEqual(row["worse_sent_datagram_bytes"], "1")
        changed = self.compare(1, after=dict(capture_to_display_p95_ms=1000))
        self.assertEqual(changed["changed_fields"], "capture_to_display_p95_ms")

    def test_deadlines_and_loss_of_a_previously_clear_start(self):
        row = self.compare(1, before=dict(first_picture_ms=3000, sharp_ms=3000),
                           after=dict(first_picture_ms="3000.001", sharp_ms="3000.001"))
        self.assertEqual((row["lost_1s"], row["lost_3s"]), ("0", "1"))
        self.assertEqual((row["new_timeout_1s"], row["new_timeout_3s"]), ("0", "1"))
        row = self.compare(1, before=dict(first_picture_ms=1000, sharp_ms=1000),
                           after=dict(first_picture_ms="1000.001", sharp_ms="1000.001"))
        self.assertEqual((row["lost_1s"], row["lost_3s"]), ("1", "0"))
        row = self.compare(1, after=dict(first_shown_psnr="37.9999999999999999"))
        self.assertEqual(row["after_pass_3s"], "0")
        self.assertEqual((row["lost_3s"], row["new_timeout_3s"]), ("1", "0"))
        self.compare(1, after=dict(session_bad=1))

    def test_no_picture_stays_in_the_output_and_never_passes(self):
        absent = dict(frames_shown=0, displayed_fps=0, first_picture_ms="NA", first_shown_psnr="NA",
                      sharp_ms="NA", blurry_ms="NA", shown_psnr_p10="NA", shown_psnr_p50="NA",
                      end_psnr="NA", capture_to_display_p50_ms="NA", capture_to_display_p95_ms="NA",
                      max_wait_ms="NA")
        for old, new in [(absent, absent), ({}, absent), (absent, {})]:
            row = self.compare(1, before=old, after=new)
            self.assertEqual(row["delta_first_picture_ms"], "NA")
            self.assertEqual(row["after_timeout_3s"], str(int(bool(new))))
            self.assertEqual(row["failed"], "1")
            self.assertEqual(row["delta_sent_datagram_bytes"], "0")
        self.compare(2, after=dict(absent, sharp_ms=0))

    def test_reject_invalid_cost_and_mixed_or_incomplete_worlds_before_output(self):
        for bad in [dict(first_flight="paced24"), dict(world_hash="wrong"), dict(seed=2),
                    dict(first_picture_ms="NaN"), dict(sent_datagram_bps=5),
                    dict(sent_datagram_bytes=-1), dict(sharp_ms="NA")]:
            self.compare(2, after=bad)
        new = [dict(r, first_flight="cold24") for r in self.rows]
        self.compare(2, data=new[:-1])
        self.compare(2, data=[new[1], *new[1:]])


if __name__ == "__main__":
    unittest.main()
