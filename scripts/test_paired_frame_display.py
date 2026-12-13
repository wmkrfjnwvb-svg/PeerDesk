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
    def compare(self, after, code):
        with tempfile.TemporaryDirectory() as temp:
            before, candidate = Path(temp) / "before", Path(temp) / "after"
            before.write_text(EVENTS)
            candidate.write_text(after)
            run = subprocess.run([sys.executable, "-I", SCRIPT, before, candidate],
                                 capture_output=True, text=True)
            self.assertEqual(run.returncode, code, run.stderr)
            return run.stdout

    def test_one_loss_cannot_be_offset(self):
        up = EVENTS.replace("36.1", "40")
        self.assertIn("提升 1", self.compare(up, 0))
        self.assertIn("下降 1", self.compare(up.replace("37.2", "37.19"), 1))

    def test_exact_identity_and_complete_evidence(self):
        for old, new in [("55,2", "56,2"), ("55,2", "55,3"), ("37.2", "NaN"),
                         ("1,20,", "1,21,"), ("abc", "other"), ("37.2", "NA")]:
            self.compare(EVENTS.replace(old, new), 2)
        self.compare(EVENTS.rsplit("abc", 1)[0], 2)
        self.compare("", 2)


if __name__ == "__main__":
    unittest.main()
