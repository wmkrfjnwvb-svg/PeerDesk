"""重建跨反馈的补片，保留等号、乱序回程和观察窗截断。"""
import csv
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class RetryEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.put("frames", "frame_id,shown_us\n12,30\n")
        self.put("feedback", "seq,processed_us,scheduled\n41,24,12:7\n42,NA,NA\n43,21,12:7\n")
        self.put("pacing", "seq,at_us,kind,frame,fragment,wire_bytes\n100,11,original,12,7,194\n"
                 "101,22,rtx,12,7,194\n102,31,rtx,12,7,194\n")
        self.put("arrivals", "seq,arrived_us\n100,29\n101,32\n")
        self.put("debug", "at_us,event,seq,frame_id,detail\n" +
                 report(43, 21, 11, 10) + report(41, 24, 22, 2))

    def put(self, table, text):
        (self.folder / (table + ".csv")).write_text(text, encoding="utf-8")

    def invoke(self):
        return subprocess.run([sys.executable, "-I", str(Path(__file__).with_name("retry_evidence.py")),
                               str(self.folder)], capture_output=True, text=True, check=False)

    def events(self):
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        return list(csv.DictReader(result.stdout.splitlines()))

    def test_local_decision_and_receiver_clock_stay_distinct(self):
        first, second = self.events()
        self.assertEqual((first["report"], first["sent_us"], first["seq"]), ("43", "11", "101"))
        self.assertEqual(first["arrived_us"], "32")
        self.assertEqual(first["status"], "arrived_after_display")
        self.assertEqual((second["report"], second["sent_us"], second["seq"]), ("41", "22", "102"))
        self.assertEqual(second["arrived_us"], "NA")
        self.assertEqual(second["status"], "departed_after_display")

    def test_outside_report_is_a_decision_not_a_departure(self):
        # 第一片获准，第二片已过重传间隔但尚未覆盖。它不占额度也不产生交网事件。
        text = (report(43, 21, 11, 10) + report(41, 24, 22, 2)).replace(
            "21,retry,43,14,fragment=4 reason=capped sent_us=NA",
            "21,retry,43,12,fragment=8 reason=outside_report sent_us=11",
        ).replace("used_bytes=174 allowance_bytes=90 capped=2",
                  "used_bytes=174 allowance_bytes=240 capped=0", 1).replace(
            "requested=3 unsent=0 early=0 capped=2 scheduled=1",
            "requested=2 unsent=0 early=0 capped=0 scheduled=1 deferred=1", 1)
        self.put("debug", "at_us,event,seq,frame_id,detail\n" + text)
        self.assertEqual([e["seq"] for e in self.events()], ["101", "102"])
        for old, new in (("deferred=1", "deferred=0"), ("43,12,fragment=8", "43,13,fragment=8"),
                         ("sent_us=11 wait_us=10 used_bytes=174", "sent_us=12 wait_us=10 used_bytes=174")):
            with self.subTest(new=new):
                self.put("debug", "at_us,event,seq,frame_id,detail\n" + text.replace(old, new))
                self.assertEqual(self.invoke().returncode, 2)

    def test_scheduled_does_not_imply_departed(self):
        self.put("pacing", "seq,at_us,kind,frame,fragment,wire_bytes\n100,11,original,12,7,194\n"
                 "101,22,rtx,12,7,194\n")
        self.put("arrivals", "seq,arrived_us\n101,30\n")
        first, second = self.events()
        self.assertEqual(first["status"], "arrived_by_display")
        self.assertEqual(second["seq"], "NA")
        self.assertEqual(second["status"], "no_departure")

    def test_rejects_early_retry_wrong_clock_and_unaccounted_request(self):
        for old, new in (("wait_us=10", "wait_us=11"), ("sent_us=22", "sent_us=21"),
                         ("requested=3", "requested=2"), ("fragment=7", "fragment=6")):
            with self.subTest(new=new):
                self.put("debug", "at_us,event,seq,frame_id,detail\n" +
                         (report(43, 21, 11, 10) + report(41, 24, 22, 2)).replace(old, new))
                result = self.invoke()
                self.assertEqual(result.returncode, 2)
                self.assertIn("invalid evidence", result.stderr)
                self.assertFalse(result.stdout)


def report(seq, at, sent, wait):
    return (f"{at},retry,{seq},12,fragment=7 reason=schedule sent_us={sent} wait_us={wait} "
            "used_bytes=0 allowance_bytes=90 capped=0\n"
            f"{at},retry,{seq},14,fragment=4 reason=capped sent_us=NA wait_us={wait} "
            "used_bytes=174 allowance_bytes=90 capped=2\n"
            f"{at},feedback,{seq},NA,requested=3 unsent=0 early=0 capped=2 scheduled=1\n")
