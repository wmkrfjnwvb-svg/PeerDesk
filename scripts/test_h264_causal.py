"""用原始交网和反馈记录约束对照诊断，不启动编码器。"""
import unittest
from pathlib import Path

from h264_causal import compare, sample, swap

ROOT = Path(__file__).resolve().parents[1] / "docs/roadmap/evidence/2026-12-15/05729"


class Causality(unittest.TestCase):
    def test_same_jitter_different_serialization_crosses_feedback_clock(self):
        a = compare(ROOT / "base-2", ROOT / "reserve-2")
        self.assertEqual(a["first_packet"], (489, 1194, 1042))
        self.assertEqual(a["first_order"], (739, "feedback:243", "media:495"))
        self.assertEqual(a["first_crossing"], (492, 246, 7604571, 7600000, 7599707))
        self.assertEqual(a["first_loss_move"], (776, "feedback:257", "media:517"))

        self.assertEqual(a["same_feedback"], ("feedback:257", 102, 406, True, False, False, True))

    def test_second_case_and_wrong_world(self):
        data = compare(ROOT / "base-5", ROOT / "share-5")
        self.assertEqual(data["first_packet"], (200, 1194, 1032))
        self.assertEqual(data["first_crossing"][:2], (203, 95))
        with self.assertRaises(ValueError):
            compare(ROOT / "base-2", ROOT / "share-5")

    def test_retracted_copy_moves_a_loss_without_resizing_originals(self):
        a = compare(ROOT / "base-7", ROOT / "delayed-7")
        self.assertIsNone(a["first_packet"])
        self.assertEqual(a["first_identity"], (643, "120:rtx:5", "120:rtx:9"))
        self.assertEqual(a["first_loss_move"], (953, "media:644", "feedback:308"))
        self.assertEqual(a["same_feedback"], ("feedback:308", 573, 39, False, True, True, False))

    def test_same_time_different_direction_or_position(self):
        before = sample(3, 1, 0, 5000, 1)
        self.assertNotEqual(before, sample(3, 0, 1, 5000, 1))
        self.assertNotEqual(before, sample(3, 1, 0, 5000, 0))
        self.assertEqual(before, sample(3, 1, 0, 5000, 1))

    def test_hold_local_threshold_and_exchange_only_the_sample(self):
        self.assertEqual(swap(114, 102, 80, 134), (False, True, True, True))
        self.assertEqual(swap(101, 101, 100, 100), (False, False, True, False))


if __name__ == "__main__":
    unittest.main()
