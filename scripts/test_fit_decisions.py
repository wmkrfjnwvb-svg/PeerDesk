import unittest
from fit_decisions import downshifts


class TestFitDecisions(unittest.TestCase):
    def test_adjacent_identical_sizes_use_frame_identity(self):
        frames = [dict(frame_id=str(i), fps_cap="10", payload_bytes="2510") for i in (160, 161)]
        log = [dict(frame_id=str(i), outcome="encoded", kind="Refine", target="335",
                    final_bytes="2504", selected="41") for i in (160, 161)]
        debug = [dict(frame_id=str(i), event="publish", at_us=str(i), detail=f"fps={f}")
                 for i, f in ((160, 10), (161, 8))]
        rows = list(downshifts(frames, log, debug))
        self.assertEqual([r["frame_id"] for r in rows], ["161"])
        self.assertEqual(rows[0]["kind"], "Refine")
        self.assertEqual(rows[0]["fps_after"], 8)

    def test_missing_encoder_record_cannot_be_silently_skipped(self):
        with self.assertRaises(ValueError):
            list(downshifts([dict(frame_id="2", fps_cap="10")], [],
                            [dict(frame_id="2", event="publish", at_us="0", detail="fps=8")]))
