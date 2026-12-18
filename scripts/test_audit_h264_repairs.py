"""补发决定、实际交网以及事后查到的到达情况是三个不同的量。"""
import gzip
from pathlib import Path
import runpy
import tempfile
import unittest

TOOLS = runpy.run_path(str(Path(__file__).with_name("audit-h264-repairs.py")))


class AuditTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "arrivals.csv").write_text("seq,arrived_us\n207,860503\n302,950111\n")
        (self.root / "feedback.csv").write_text("seq,generated_us\n17,860000\n")
        (self.root / "pacing.csv").write_text("kind,wire_bytes\noriginal,200\nrtx,190\n")
        self.source = self.root / "network.csv"
        self.source.write_text(
            "trace_id,step,at_us,elapsed_ns,phase,call_id,parent_id,function,"
            "frame_id,media_seq,feedback_seq,detail\n"
            + "".join(
                f'abc,{i},950111,1,decision,1,0,repair.evidence,8,{seq},17,'
                f'"fragment=20 kind={kind} sent_us=754967 coverage=Ahead high=Some(206) '
                f'reported_us=None reason={why}"\n'
                for i, (seq, kind, why) in enumerate([
                    (207, "Media", "Schedule"), (300, "Media", "Schedule"),
                    (301, "Retransmit", "Schedule"), (302, "Media", "Schedule"),
                    (303, "Media", "TooEarly"),
                ], 1)
            )
        )

    def test_real_arrival_cannot_be_used_as_a_sender_observation(self):
        rows = list(TOOLS["scheduled"](self.root))
        self.assertEqual(rows[0]["coverage"], "Ahead")
        self.assertEqual(rows[0]["state"], "before_decision")
        totals = TOOLS["summary"](self.root)
        self.assertEqual(totals["scheduled"], 4)
        self.assertEqual(totals["dispatched"], 1)
        self.assertEqual(totals["wire_bytes"], 190)
        for key in ("repeat", "before_decision", "no_arrival_record", "same_tick", "ahead_in_return"):
            self.assertEqual(totals[key], 1, key)

    def test_archive_identity(self):
        plain = TOOLS["summary"](self.root)
        zipped = self.root / "network.csv.gz"
        zipped.write_bytes(gzip.compress(self.source.read_bytes()))
        with self.assertRaises(ValueError):
            TOOLS["summary"](self.root)
        self.source.rename(self.root / "plain")
        self.assertEqual(plain, TOOLS["summary"](self.root))


if __name__ == "__main__":
    unittest.main()
