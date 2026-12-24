"""显示端独立实验的时间线与逐帧画质对照。"""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("paired_frame_display.py")
EVENTS = """world_hash,seed,session,screen,source,event,at_us,frame_id,captured_source,captured_us,luma_psnr_db
abc,1,1,1,1,source,0,NA,NA,NA,NA
abc,1,1,1,1,shown,40,1,1,5,36.1
abc,1,1,1,1,shown,55,2,1,20,37.2
abc,1,1,1,1,end,63,NA,NA,NA,NA
"""


class PairedFrameDisplay(unittest.TestCase):
    def compare(self, after, code, *flags, baseline=EVENTS):
        with tempfile.TemporaryDirectory() as temp:
            before, candidate = Path(temp) / "before", Path(temp) / "after"
            before.write_text(baseline)
            candidate.write_text(after)
            run = subprocess.run([sys.executable, "-I", SCRIPT, before, candidate, *flags],
                                 capture_output=True, text=True)
            self.assertEqual(run.returncode, code, run.stderr)
            return run.stdout

    def test_one_loss_cannot_be_offset(self):
        up = EVENTS.replace("36.1", "40")
        self.assertIn("提升 1", self.compare(up, 0))
        self.assertIn("下降 1", self.compare(up.replace("37.2", "37.19"), 1))

    def test_same_capture_has_no_delay_or_quality_tolerance(self):
        earlier = EVENTS.replace("55,2", "54,3")
        self.assertIn("提前 1", self.compare(earlier, 0, "--by-capture"))
        self.assertIn("变晚 1", self.compare(earlier.replace("40,1", "41,1"), 1, "--by-capture"))
        self.assertIn("下降 1", self.compare(earlier.replace("37.2", "37.199"), 1, "--by-capture"))

    def test_ignore_zero_duration_and_preserve_input_timeline(self):
        line = "abc,1,1,1,1,shown,40,9,1,1,22.1\n"
        extra = EVENTS.replace("abc,1,1,1,1,shown,40", line + "abc,1,1,1,1,shown,40")
        self.assertIn("新增 0", self.compare(extra, 0, "--by-capture"))
        self.assertIn("新增 1", self.compare(extra.replace("40,9", "35,9"), 0, "--by-capture"))
        self.assertIn("遗漏 1", self.compare(EVENTS.replace("55,2", "63,2"), 1, "--by-capture"))
        self.compare(EVENTS.replace("end,63", "end,64"), 2, "--by-capture")
        self.compare(EVENTS.replace("1,20,37", "1,5,37"), 2, "--by-capture")
        self.compare(EVENTS.replace("abc", "def"), 2, "--by-capture")

    def test_delivery_can_cross_a_source_change(self):
        old = "abc,1,1,1,1,shown,55,2,1,20,37.2\n"
        new = "abc,1,1,1,2,source,50,NA,NA,NA,NA\n"
        base = EVENTS.replace("1,end", "2,end")
        before = base.replace(old, new + old.replace("1,shown", "2,shown"))
        after = base.replace(old, old.replace("55,2", "49,2") + new)
        self.assertIn("提前 1", self.compare(after, 0, "--by-capture", baseline=before))
        changed = after.replace("source,50", "source,51")
        self.compare(changed, 2, "--by-capture", baseline=before)
        self.compare(after, 2, baseline=before)

    def test_exact_identity_and_complete_evidence(self):
        for old, new in [("55,2", "56,2"), ("55,2", "55,3"), ("37.2", "NaN"),
                         ("1,20,", "1,21,"), ("abc", "other"), ("37.2", "NA")]:
            self.compare(EVENTS.replace(old, new), 2)
        self.compare(EVENTS.rsplit("abc", 1)[0], 2)
        self.compare("", 2)


if __name__ == "__main__":
    unittest.main()
