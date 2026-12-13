"""小时间线只允许用发布前在发送端真正处理过的报告。"""
from pathlib import Path
import runpy
import unittest


class LossTest(unittest.TestCase):
    def sample(self, events):
        audit = runpy.run_path(str(Path(__file__).with_name("original_holes.py")))["audit"]
        sent = {"4": (10, "original"), "5": (12, "original"), "6": (11, "parity"),
                "7": (12, "rtx"), "8": (13, "probe"), "9": (14, "original")}
        reports = {"2": (20, "4:NA|5:0|6:NA|7:NA|8:NA"),
                   "3": (20, "4:NA|9:20"), "4": (None, "5:NA")}
        return list(audit(events, sent, reports, 5))

    def test_same_time_sequence_and_receipt_age(self):
        events = [(20, "publish", "1"), (20, "feedback", "2"), (20, "publish", "2"),
                  (20, "feedback", "3"), (20, "publish", "3"), (21, "publish", "4"),
                  (25, "publish", "5")]
        self.assertEqual(self.sample(events), [
            (1, 20, 0, 0, "NA"), (2, 20, 2, 1, 500), (3, 20, 3, 1, 333),
            (4, 21, 2, 0, 0), (5, 25, 0, 0, "NA")])

    def test_no_publication_is_missing_evidence(self):
        with self.assertRaisesRegex(ValueError, "发布"):
            self.sample([(20, "feedback", "2"), (20, "feedback", "3")])

    def test_reject_unprocessed_or_mistimed_report(self):
        for at, seq in [(19, "2"), (20, "4")]:
            with self.subTest(seq=seq), self.assertRaisesRegex(ValueError, "报告"):
                self.sample([(at, "feedback", seq)])

    def test_incomplete_debug_is_not_a_zero_loss_sample(self):
        with self.assertRaisesRegex(ValueError, "遗漏"):
            self.sample([(20, "feedback", "3")])
