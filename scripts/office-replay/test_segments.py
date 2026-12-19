import unittest

from segments import run


def frame(t=0, size=1000, decode=1, key=False):
    return dict(submit_ms=t, size_bytes=size, decode_ms=decode, keyframe=key)


def simulate(frames, **options):
    profile = dict(access_mbps=8, backbone_mbps=8, access_queue_ms=10,
                   backbone_queue_ms=10, packet_bytes=1000)
    return run(frames, {**profile, **options})


class SegmentsTest(unittest.TestCase):
    def test_pipeline_and_propagation(self):
        source = frame(10, 2500, 2)
        row, = simulate([source], access_delay_ms=3, backbone_delay_ms=4)
        self.assertEqual(row["packet_count"], 3)
        self.assertEqual(row["access_wait_ms"], 2)
        self.assertEqual(row["access_end_ms"], 12.5)
        self.assertEqual(row["backbone_wait_ms"], 0.5)
        self.assertEqual(row["backbone_end_ms"], 16.5)
        self.assertEqual(row["arrival_ms"], 20.5)
        self.assertEqual(row["latency_ms"], 12.5)
        self.assertNotIn("latency_ms", source)

    def test_backlog_at_exact_capacity_and_busy_decoder(self):
        a, b = simulate([frame(decode=5), frame()], access_queue_ms=1,
                        backbone_queue_ms=0, receiver_ready_ms=4)
        self.assertEqual(a["receiver_wait_ms"], 2)
        self.assertEqual(b["arrival_ms"], 3)
        self.assertEqual(b["receiver_wait_ms"], 6)
        self.assertEqual(b["decode_end_ms"], 10)

    def test_partial_loss_and_refresh(self):
        rows = simulate([frame(size=3000, key=True), frame(2), frame(3, key=True),
                         frame(4)], access_queue_ms=1)
        self.assertEqual([r["status"] for r in rows],
                         ["drop_access", "wait_keyframe", "decoded", "decoded"])
        self.assertEqual(rows[0]["access_dropped_packets"], 1)
        self.assertIsNone(rows[0]["arrival_ms"])
        self.assertEqual(rows[1]["arrival_ms"], 4)
        self.assertIsNone(rows[1]["decode_end_ms"])
        self.assertEqual(rows[2]["receiver_wait_ms"], 0)

    def test_downstream_loss_remaining_packets_still_use_link(self):
        a, b = simulate([frame(size=3000), frame(3, key=True)],
                        backbone_mbps=4, backbone_queue_ms=0)
        # Hop 2 accepts at 1 and 3, drops at 2 and 4. Lost key cannot recover.
        self.assertEqual(a["backbone_end_ms"], 5)
        for row in (a, b):
            self.assertEqual(row["status"], "drop_backbone")
            self.assertEqual(row["backbone_dropped_packets"], 1)
            self.assertIsNone(row["latency_ms"])
        self.assertIsNone(b["backbone_wait_ms"])

    def test_overhead_and_missing_hop(self):
        a, b = simulate([frame(size=900), frame()], overhead_bytes=100,
                        access_queue_ms=0)
        self.assertEqual(a["arrival_ms"], 2)
        self.assertIsNone(b["backbone_end_ms"])
        self.assertEqual(b["backbone_dropped_packets"], 0)

    def test_validation(self):
        self.assertEqual(simulate([]), [])
        for frames in ([frame(1), frame()], [frame(size=0)], [frame(key="0")],
                       [frame(decode=float("nan"))]):
            with self.assertRaises(ValueError):
                simulate(frames)
        for profile in (dict(access_mbps=0), dict(backbone_queue_ms=-1),
                        dict(packet_bytes=1.5), dict(overhead_bytes=-1)):
            with self.assertRaises(ValueError):
                simulate([], **profile)


if __name__ == "__main__":
    unittest.main()
