"""只有干预前的真实时钟和包一致，才可以区分回程本身与结算的效果。"""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class ConfirmationTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.used, self.held = (Path(tmp.name) / name for name in ("use", "hold"))
        for d in (self.used, self.held):
            d.mkdir()
            t = 20 if d == self.used else "NA"
            (d / "feedback.csv").write_text(
                "seq,generated_us,processed_us,floor,delivered,wire_bytes,reason\n"
                "0,8,NA,2,3,40,settled\n"
                f"1,10,{t},2,3,40,confirmation\n")
            (d / "pacing.csv").write_text("at_us,seq,wire_bytes\n3,0,1194\n12,1,200\n")
            (d / "arrivals.csv").write_text("seq,arrived_us\n0,7\n")
        (self.held / "withheld.csv").write_text("seq,arrived_us\n1,20\n")

    def compare(self):
        script = Path(__file__).with_name("paired_confirmation.py")
        return subprocess.run([sys.executable, "-IB", script, self.used, self.held],
                              text=True, capture_output=True, check=False)

    def test_later_packets_may_differ(self):
        with (self.used / "pacing.csv").open("a") as stream:
            stream.write("21,2,401\n")
        result = self.compare()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1,20,2,40,2,1,2", result.stdout)

    def test_old_packet_or_return_mismatch_is_not_comparable(self):
        for name, before, after in [
            ("pacing", "1194", "1193"), ("arrivals", "0,7", "0,8"),
            ("feedback", "3,40", "3,41"), ("withheld", "1,20", "1,19"),
            ("feedback", "confirmation", "settled"), ("withheld", "1,20", ""),
            ("feedback", "8,NA", "8,12"), ("withheld", "1,20", "1,20\n1,20")]:
            path = self.held / (name + ".csv")
            text = path.read_text()
            with self.subTest(name=name, change=after):
                path.write_text(text.replace(before, after))
                self.assertNotEqual(self.compare().returncode, 0)
                path.write_text(text)
