"""区分接收端报整帧、发送端调度、实际出队和恢复。"""
import unittest
from whole_retry import inspect_frame


class TestWholeRetry(unittest.TestCase):
    def setUp(self):
        self.packets = [
            dict(seq=seq, kind=kind, fragment=part, wire_bytes=size, at_us=at)
            for seq, kind, part, size, at in [
                (794, "original", 0, 1194, 4999950),
                (795, "original", 1, 49, 4999950),
                (796, "parity", 0, 1200, 4999950),
                (808, "rtx", 0, 1194, 5107741),
                (809, "rtx", 1, 49, 5107741),
                (817, "rtx", 1, 49, 5186524),
            ]]
        self.arrivals = {808: 5136732, 817: 5213913}

    def test_tail_waits_for_second_attempt(self):
        row = inspect_frame(self.packets, self.arrivals)
        self.assertEqual(row["initial_arrived"], 0)
        self.assertEqual(row["first_retry_missing"], 1)
        self.assertEqual(row["first_retry_missing_bytes"], 49)
        self.assertEqual(row["last_missing_fragment"], 1)
        self.assertEqual(row["last_arrival_us"], 5213913)
        self.assertEqual(row["arrival_span_us"], 77181)

    def test_late_original_is_not_a_link_loss(self):
        row = inspect_frame(self.packets, {**self.arrivals, 795: 5123000})
        self.assertEqual(row["initial_arrived"], 1)
        self.assertIsNone(row["arrival_span_us"])

    def test_incomplete_retry_is_not_a_second_loss(self):
        row = inspect_frame(self.packets[:4], self.arrivals)
        self.assertEqual(row["not_retried"], 1)
        self.assertEqual(row["first_retry_missing"], 0)
        self.assertIsNone(row["last_arrival_us"])

    def test_unresolved_keeps_missing(self):
        self.assertIsNone(inspect_frame(self.packets, {808: 5136732})["last_arrival_us"])

    def test_frame_53_actual_wire_rounds(self):
        from pathlib import Path
        from whole_retry import audit

        root = Path(__file__).resolve().parents[1] / "docs/roadmap/evidence/2026-12-13/h264"
        frames = list(audit(root / "cfe278d-4470478e18e2e176"))
        row = next(r for r in frames if r["frame"] == 53)
        self.assertEqual((row["generated_us"], row["processed_us"]), (5080000, 5107741))
        self.assertEqual(row["requests"], 3)
        self.assertEqual(row["initial_arrived"], 0)
        self.assertEqual(row["first_retry_missing_bytes"], 49)
        self.assertEqual(row["arrival_span_us"], 77181)
