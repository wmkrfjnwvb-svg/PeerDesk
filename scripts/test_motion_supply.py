"""高刷回放的离线对账。小例子只测计数与缺测，不代表编码或链路性能。"""
import csv
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("motion_supply.py")
KEY = "template_hash,seed,mode,source_fps,target_fps"
ID = "0123456789abcdef,1,uniform,60,60"


class Supply(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        root = Path(td.name)
        self.run_dir = root / "case"
        self.run_dir.mkdir()
        self.summary = root / "case.csv"
        self.out = root / "result"
        hz_time = [(30, 66666), (60, 50000), (144, 41666), (240, 41666), (360, 41666)]
        self.summary.write_text(
            KEY + ",hz,duration_us,captures,starts,encoded,assembled,decoded,delivered,sampled\n"
            + "".join(f"{ID},{hz},100000,6,4,3,3,3,3,1\n" for hz, _ in hz_time))
        self.write("captures", """captured_us,video_frame,effective_fps,decision,has_output
0,1,60,start,true
16666,13,60,encoding,NA
33333,25,60,start,true
50000,37,60,start,true
66666,49,30,cadence,NA
83333,61,30,start,true
""")
        self.write("frames", """frame_id,captured_us,encoded_us,shown_us,budget_bytes,payload_bytes
1,0,20000,40000,100,201
2,33333,34000,40000,100,201
3,50000,55000,99999,100,201
""")
        self.write("samples", "hz,sampled_us,frame_id\n" +
                   "".join(f"{hz},{at},2\n" for hz, at in hz_time))

    def write(self, name, data):
        (self.run_dir / f"{name}.csv").write_text(data)

    def limits(self, cpu=60, fit=30, ready="true"):
        times = [0, 16666, 33333, 50000]
        self.write("limits", KEY + ",captured_us,cpu_fps,fit_fps,transport_ready\n" +
                   "".join(f"{ID},{t},60,60,true\n" for t in times) +
                   f"{ID},66666,{cpu},{fit},{ready}\n{ID},83333,{cpu},{fit},true\n")

    def check_output(self, *extra, ok=True):
        result = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--out", self.out, self.summary, *extra],
            text=True, capture_output=True)
        if ok:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def rows(self, name):
        with (self.out / f"{name}.csv").open() as source:
            return list(csv.DictReader(source))

    def test_budget_cut_worker_busy_and_panel_are_separate(self):
        self.limits()
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["service_us"], row["payload_bytes"], row["budget_bytes"]),
                         ("25667", "603", "300"))
        self.assertEqual(row["last_transport_gate_us"], "NA")
        self.assertEqual((row["encoding"], row["pending_output"], row["over_budget"]), ("1", "1", "3"))
        self.assertEqual((row["cpu_only"], row["fit_only"], row["both"]), ("0", "1", "0"))
        change, = self.rows("changes")
        self.assertEqual((change["captured_us"], change["last_frame"]), ("66666", "3"))
        panels = self.rows("panel")
        self.assertEqual(len(panels), 5)
        for p in panels:
            self.assertEqual((p["sampled"], p["superseded"], p["cutoff"]), ("1", "1", "1"))
        self.check_output(ok=False)

    def test_two_reasons_block_the_same_tick(self):
        self.limits(30, 30)
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["cpu_only"], row["fit_only"], row["both"]), ("0", "0", "1"))

    def test_transport_would_still_block(self):
        self.limits(30, 60, "false")
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["cpu_below"], row["cpu_only"], row["overlap"]), ("2", "0", "1"))

    def test_completion_precedes_capture_at_equal_time(self):
        p = self.run_dir / "frames.csv"
        p.write_text(p.read_text().replace("20000", "33333"))
        self.limits(30, 60)
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["cpu_below"], row["cpu_only"]), ("2", "1"))

    def test_busy_worker_cannot_also_reach_the_network_gate(self):
        p = self.run_dir / "captures.csv"
        p.write_text(p.read_text().replace("encoding", "key_pending"))
        self.check_output(ok=False)
        self.assertFalse(self.out.exists())

    def test_rejects_early_start_under_lower_cap(self):
        p = self.run_dir / "captures.csv"
        p.write_text(p.read_text().replace("83333,61,30", "83333,61,20"))
        self.check_output(ok=False)
        self.assertFalse(self.out.exists())

    def test_old_run_cannot_name_the_signal(self):
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["adaptive"], row["unknown"], row["cpu_below"]), ("1", "1", "NA"))

    def test_transport_gate_is_observed_only_when_asked(self):
        p = self.run_dir / "captures.csv"
        p.write_text(p.read_text().replace("83333,61,30,start,true", "83333,61,30,pacer,NA"))
        self.summary.write_text(self.summary.read_text().replace(",6,4,", ",6,3,"))
        self.check_output()
        row, = self.rows("sender")
        self.assertEqual((row["last_transport_gate_us"], row["pacer"]), ("83333", "1"))

    def test_wrong_limit_or_repeated_identity(self):
        self.limits(60, 60)
        self.check_output(ok=False)
        self.assertFalse(self.out.exists())
        self.limits()
        self.check_output(self.summary, ok=False)
        self.assertFalse(self.out.exists())

    def test_wrong_frame_at_refresh(self):
        p = self.run_dir / "samples.csv"
        p.write_text(p.read_text().replace("30,66666,2", "30,66666,1"))
        self.check_output(ok=False)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
