"""Check the evidence boundaries of a refinement, including lost and delayed feedback."""
import unittest

from refine_receipt import receipt, encoded, retries


def report(seq, at, processed, floor=11, mask=1):
    return dict(seq=str(seq), generated_us=str(at), processed_us=str(processed),
                floor=str(floor), delivered=str(mask))


class RefineTest(unittest.TestCase):
    def test_generation_and_positive_processing_are_separate(self):
        replies = [report(1, 40, 70), report(2, 90, 110, mask=0),
                   report(3, 100, "NA"), report(4, 120, 190, 12, 3),
                   report(5, 130, 170, 12, 3)]
        self.assertEqual(receipt(11, 85, replies), ("3", "100", "5", "170"))
        self.assertEqual(receipt(11, 85, replies[:3]), ("3", "100", "NA", "NA"))
        self.assertEqual(receipt(11, 150, replies), ("NA",) * 4)

    def test_wait_is_not_a_published_frame(self):
        log = ["frame_id=8 at_us=40 outcome=wait",
               "frame_id=8 at_us=80 outcome=encoded kind=Refine selected=18"]
        self.assertEqual(encoded(log)[8]["at_us"], "80")
        with self.assertRaises(ValueError):
            encoded(log + log)

    def test_only_real_departures_after_display_are_counted(self):
        sent = [dict(at_us=str(t), wire_bytes="300") for t in [40, 50, 80]]
        self.assertEqual(retries(sent, "50"), (3, 900, 300))
        self.assertEqual(retries(sent, "NA"), (3, 900, "NA"))
        self.assertEqual(retries([], "50"), (0, 0, 0))
