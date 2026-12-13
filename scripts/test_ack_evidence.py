"""帧号、回执和实际显示是独立的证据。"""

from pathlib import Path
import runpy
import tempfile
import unittest

TOOL = Path(__file__).with_name("ack_evidence.py")


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.world = Path(tmp.name)
        self.write("frames", "frame_id,encoded_us,settled_us,verdict,shown_us,trigger_frame\n"
                   "3,1,10,timeout,7,4\n4,6,11,skipped,NA,NA\n5,10,NA,NA,NA,NA\n")
        self.write("pacing", "seq,frame,kind,at_us\n0,3,original,1\n1,NA,probe,2\n"
                   "2,3,parity,2\n3,4,original,7\n4,4,rtx,8\n")
        self.write("arrivals", "seq,arrived_us\n0,4\n1,5\n2,6\n4,14\n")
        self.feedback("0,8,NA,3,1\n1,9,11,4,2\n")
        self.tool = runpy.run_path(str(TOOL))

    def write(self, name, text):
        (self.world / (name + ".csv")).write_text(text, encoding="utf-8")

    def feedback(self, body):
        self.write("feedback", "seq,generated_us,processed_us,floor,delivered\n" + body)

    def test_real_frame_wins_over_trigger_and_video_sequence_over_feedback_sequence(self):
        counts, (a, b) = self.tool["analyze"](self.world, 15)
        self.assertEqual((a["frame_id"], a["shown_us"], a["arrived_by_settle"]), (3, 7, 2))
        self.assertEqual((a["at_settlement"], a["status"]), ("unprocessed", "late"))
        self.assertEqual((b["frame_id"], b["arrived_by_settle"], b["arrived"]), (4, 0, 1))
        self.assertEqual((b["status"], b["shown_us"]), ("negative", None))
        self.assertEqual((counts["open"], counts["timeout_shown"]), (1, 1))

    def test_cutoff_includes_ties_but_hides_later_feedback_and_arrival(self):
        counts, (a,) = self.tool["analyze"](self.world, 10)
        self.assertEqual((a["status"], a["processed_us"]), ("unprocessed", None))
        self.assertEqual(counts["open"], 2)
        _, (_, b) = self.tool["analyze"](self.world, 11)
        self.assertEqual(b["arrived"], 0)

    def test_mask_last_bit_outside_and_wrap(self):
        bit = self.tool["bit"]
        self.assertEqual(bit(34, 1 << 31, 3), 1)
        self.assertIsNone(bit(35, 0, 3))
        self.assertIsNone(bit(2, 0, 3))
        self.assertEqual(bit(0, 2, 2**32 - 1), 1)

    def test_first_processed_may_be_a_later_generated_report(self):
        self.feedback("0,7,15,3,1\n1,9,10,3,1\n")
        _, (a, b) = self.tool["analyze"](self.world, 15)
        self.assertEqual((a["status"], a["processed_seq"]), ("timely", 1))
        self.assertEqual(b["status"], "not_generated")

    def test_older_than_mask_has_no_explicit_negative(self):
        self.feedback("0,7,10,35,0\n")
        _, (a, _) = self.tool["analyze"](self.world, 12)
        self.assertEqual(a["status"], "not_generated")

    def test_open_frame_is_not_a_loss_and_world_is_retained_without_failures(self):
        self.write("frames", "frame_id,encoded_us,settled_us,verdict,shown_us,trigger_frame\n"
                   "3,1,10,ack,NA,NA\n4,6,NA,NA,NA,NA\n")
        counts, rows = self.tool["analyze"](self.world, 15)
        self.assertEqual((counts["ack_unshown"], counts["open"], rows), (1, 1, []))

    def test_only_direct_receipt_worlds_are_paired_without_silently_dropping_one(self):
        worlds = self.tool["worlds"]
        roots = [self.world / name for name in ("one", "two")]
        for root in roots:
            (root / "static").mkdir(parents=True)
            (root / "static" / "frames.csv").touch()
            (root / "a").mkdir()
            (root / "a" / "feedback.csv").touch()
        self.assertEqual(worlds(roots), ["a"])
        (roots[0] / "b").mkdir()
        (roots[0] / "b" / "feedback.csv").touch()
        with self.assertRaises(ValueError):
            worlds(roots)

    def test_unknown_arrival_identity_refuses_join(self):
        self.write("arrivals", "seq,arrived_us\n7,5\n")
        with self.assertRaises(ValueError):
            self.tool["analyze"](self.world, 12)


if __name__ == "__main__":
    unittest.main()
