"""离线原片窗口的反例与正对照。"""

import runpy
import unittest
from tempfile import TemporaryDirectory
from pathlib import Path

source = runpy.run_path(str(Path(__file__).with_name("original_lifetime.py")))
observe = source["observe"]
Wire = source["Wire"]


def sample(kinds=("parity",), sends=(0, 0, 20_000), recv=(10_000, 18_000, 30_000),
           ready=50_000, rate=100_000):
    packets = [Wire(0, 1, sends[0], 1200, "original"), Wire(1, 1, sends[1], 1000, "original")]
    packets.extend(Wire(i, 0, 1000, 1200, k) for i, k in enumerate(kinds, 2))
    last = len(packets)
    packets.append(Wire(last, 2, sends[2], 200, "original"))
    answers = {0: (30_000, recv[0]), 1: (30_000, recv[1]), last: (ready, recv[2])}
    return list(observe(packets, answers, [(0, rate), (ready, 3_000_000)], 0))


class Lifetime(unittest.TestCase):
    def test_receiver_clock_and_full_ack_are_separate(self):
        w, = sample()
        self.assertEqual((w.offered, w.delivered, w.closed), (880000, 474074, 384000))
        self.assertEqual((w.target, w.clean, w.raises), (100000, True, True))

    def test_interference_is_not_payload_and_probe_is_not_original(self):
        for kind in ("probe", "rtx"):
            w, = sample((kind,))
            self.assertEqual((w.total, w.clean, w.parities), (2400, False, 0))

    def test_first_send_ages_even_when_ack_is_late(self):
        w, = sample(ready=500000)
        self.assertFalse(w.fresh)
        self.assertTrue(sample(ready=2_000_000))
        self.assertFalse(sample(ready=2_000_001))

    def test_unknown_and_compressed_receipts_are_not_speed(self):
        self.assertFalse(sample(recv=(10000, None, 30000)))
        self.assertFalse(sample(recv=(10000, 11000, 13000)))
        w, = sample(recv=(10000, 10000, 30000))
        self.assertFalse(w.clean)

    def test_idle_time_and_capacity_reserve_cannot_be_subtracted(self):
        w, = sample(sends=(0,0,500000), recv=(10000,18000,530000), ready=560000)
        self.assertFalse(w.clean or w.raises)
        w, = sample(rate=360000)
        self.assertGreater(w.delivered, w.target)
        self.assertFalse(w.raises)

    def test_history_marks_unavailable_and_never_renews(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.log"
            path.write_text("G,0,90000\nS,0,1,0,1200,Media\n"
                            "R,0,1,10000,0,0\nR,0,1,20000,0,8000\n")
            _, answers, _ = source["inputs"](path)
            self.assertEqual(answers, {0: (10000, None)})
            path.write_text("G,0,90000\n")
            with self.assertRaises(ValueError):
                source["inputs"](path)

    def test_preexisting_large_frame_does_not_certify_small_frames(self):
        packets = [Wire(i, 1 if i < 3 else 2, i*10000, 1000, "original") for i in range(4)]
        answers = {i: (60000, i*10000+15000) for i in range(4)}
        args = (packets, answers, [(0, 100000)], 0)
        self.assertFalse(list(observe(*args)))
        self.assertTrue(any(w.raises for w in observe(*args, include_large=True)))

    def test_incomplete_frame_cannot_be_a_complete_window(self):
        packets = [Wire(i, i//2+1, i*10000, 1000, "original") for i in range(4)]
        answers = {i: (60000, i*10000+15000) for i in (0,2,3)}
        w, = observe(packets, answers, [(0, 100000)], 0)
        self.assertFalse(w.whole or w.clean)


if __name__ == "__main__":
    unittest.main()
