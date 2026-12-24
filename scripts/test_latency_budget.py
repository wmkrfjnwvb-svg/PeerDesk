"""Regression checks for the offline latency audit and delayed feedback."""
import unittest
from latency_budget import split
from pipeline_shadow import Pipeline, replay


def frame(t, result='shown'):
    return dict(captured_us=t, encoded_us=t+10, first_send_us=t+12,
                first_packet_us=t+30, shown_us=t+50, assembly_us=8,
                decode_us=6, handoff_us=1, present_us=1, result=result,
                bytes=100, link_bps=80_000_000)


class Timing(unittest.TestCase):
    def test_first_packet_contains_host(self):
        r = dict(first_packet_ms=85, inject_ms=23, wait_encode_ms=1,
                 encode_ms=10, assembly_ms=6, queue_ms=1, decode_ms=7,
                 gui_ms=1, receive_ms=14, total_ms=100)
        self.assertEqual(sum(split(r).values()), 100)
        self.assertEqual(split(r)["remainder"], 51)
        with self.assertRaises(ValueError):
            split(dict(r, encode_ms=100))

    def test_no_future_observations(self):
        model = Pipeline(1000)
        for i in range(8):
            t = i * 100
            self.assertIsNone(model.predict(t, t+10, 100, 80_000_000))
            model.observe(frame(t))
        self.assertIsNone(model.predict(1739, 1749, 100, 80_000_000))
        self.assertEqual(len(model.history), 7)
        self.assertIsNotNone(model.predict(1740, 1750, 100, 80_000_000))

    def test_unshown_frame_still_occupies_link(self):
        m = Pipeline()
        m.predict(0, 10, 1000, 8_000_000)
        self.assertIsNone(m.observe(frame(0, 'lost')))
        m.predict(100, 110, 100, 8_000_000)
        self.assertEqual(m.tx_free, 1110)
        self.assertFalse(m.pending)

    def test_bad_samples_and_cold_start(self):
        items = [frame(0), frame(500, 'lost'), dict(frame(600), decode_us=-1),
                 dict(frame(700), link_bps=0)]
        counts = replay(items, 50)
        self.assertEqual([counts[k] for k in ('missing','invalid','cold','scored')],
                         [1, 2, 1, 0])

    def test_primary_score_excludes_warmup(self):
        rows = [frame(i * 2_000_000) for i in range(12)]
        result = replay(rows, 49)
        self.assertEqual(result['cold'], 8)
        self.assertEqual(result['scored'], 4)
        self.assertEqual(result['late'], 4)


if __name__ == '__main__':
    unittest.main()
