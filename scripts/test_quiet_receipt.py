"""把超时前就有的肯定报告与之后才生成的证据分开。"""
import unittest
from quiet_receipt import classify


def report(seq, generated, processed, *, floor=5, mask=1):
    return dict(seq=str(seq), generated_us=str(generated), processed_us=str(processed),
                floor=str(floor), delivered=str(mask), wire_bytes="57")


class Evidence(unittest.TestCase):
    def test_later_feedback_cannot_prove_an_earlier_timeout_was_safe(self):
        reports = [report(4, 130, "NA"), report(5, 201, 211)]
        r = classify(reports, 5, 100, 200, 120)
        self.assertEqual((r["positive_before"], r["unprocessed_before"]), (1, 1))
        self.assertEqual((r["first_seq"], r["first_processed_us"]), (4, 211))
        self.assertEqual(r["picture"], "before")

    def test_no_new_evidence_from_other_frames(self):
        r = classify([report(1, 100, 110, floor=37), report(2, 101, 150, mask=0)], 5, 90, 140, None)
        self.assertEqual((r["positive_before"], r["first_seq"], r["picture"]), (0, None, "none"))

    def test_on_boundary_does_not_imply_order(self):
        r = classify([report(0, 175, 200), report(1, 200, "NA")], 5, 100, 200, 200)
        self.assertEqual((r["positive_before"], r["unprocessed_before"], r["picture"]), (1, 0, "same_time"))

    def test_late_picture_and_negative_time(self):
        self.assertEqual(classify([], 5, 105, 110, 130)["picture"], "after")
        with self.assertRaises(ValueError):
            classify([report(1, 180, 150)], 5, 100, 200, 110)
