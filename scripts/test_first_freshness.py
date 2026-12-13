"""第一眼必须用当时桌面，不能用后来追上的一帧补考。"""
import unittest
from first_freshness import first


def frame(number, capture, show, db="38"):
    return dict(frame_id=str(number), captured_us=str(capture),
                shown_us=str(show), luma_psnr_db=db)


class FirstTests(unittest.TestCase):
    def test_first_display_can_skip_the_first_encoded_frame(self):
        row = first([frame(1, 0, "NA"), frame(2, 10, 150)], [0, 10])
        self.assertEqual(row["first"], 2)
        self.assertTrue(row["current36"])

    def test_clear_but_stale_cannot_be_repaired_by_the_next_display(self):
        row = first([frame(1, 0, 120), frame(2, 20, 130)], [0, 10])
        self.assertTrue(row["matched38"])
        self.assertFalse(row["current36"])
        self.assertTrue(row["stale"])

    def test_limits_and_missing(self):
        row = first([frame(1, 0, 3_000_000, "36")], [0])
        self.assertTrue(row["current36"])
        self.assertFalse(row["current38"])
        self.assertFalse(first([frame(1, 0, "NA")], [0])["current36"])
        for bad in (frame(1, 20, 10), frame(1, 0, 1, "nan")):
            with self.assertRaises(ValueError):
                first([bad], [0])
