"""Check that ambiguous losses and out-of-order retries remain distinguishable."""

import unittest

from pathlib import Path
from tempfile import TemporaryDirectory

from frame_waits import Packet, analyze, audit, breakdown


def packet(seq, sent, arrived, retry=True, frame=1, fragment=2, parity=False):
    return Packet(seq, frame, fragment, retry, parity, sent, arrived, 100)


class Waits(unittest.TestCase):
    def test_unpaired_bytes_and_mislabeled_trigger_fail(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            header = ("frame,change_us,capture_us,encoded_us,first_send_us,first_receive_us,"
                      "decode_queued_us,decode_start_us,decode_ready_us,shown_us,"
                      "trigger_frame,trigger_seq,trigger_retry,trigger_parity,"
                      "sent_bytes,retry_bytes,received_bytes\n")
            path = root / "frames.csv"
            (root / "packets.csv").write_text(
                "seq,frame,fragment,retry,parity,sent_us,received_us,bytes\n"
                "0,1,0,false,false,0,8,100\n", encoding="utf-8")
            row = "1,0,0,0,0,8,8,8,8,8,1,0,false,false,100,0,100\n"
            path.write_text(header + row, encoding="utf-8")
            events, retries = analyze(root)
            self.assertEqual(events[0][0], 8)
            self.assertEqual(retries, {})
            for bad in (row.replace("100", "99"), row.replace("false,", "true,"), row + row):
                path.write_text(header + bad, encoding="utf-8")
                with self.assertRaises(ValueError):
                    analyze(root)

    def test_first_success_is_not_always_the_first_attempt(self):
        report = audit([
            packet(1, 0, 60, False), packet(2, 10, 30),
            packet(3, 20, 40), packet(4, 50, 70),
            packet(5, 70, None, False, fragment=3), packet(6, 80, 90, fragment=3),
            packet(7, 91, None, False, fragment=4), packet(8, 93, None, fragment=4),
        ])
        self.assertEqual(report[1], {"overtook": 100, "pending": 100, "arrived": 100,
                                     "first_observed": 100, "unknown": 100})

    def test_parity_is_not_another_attempt_and_frame_ids_are_independent(self):
        log = [packet(1, 0, 10, False), packet(2, 20, 21, False, frame=2, parity=True)]
        with self.assertRaises(ValueError):
            audit(log + [packet(3, 30, 40, frame=2)])
        self.assertEqual(audit(log), {})

    def test_clock_and_order_errors(self):
        for log in ([packet(3, 4, 2, False)], [packet(2, 4, 5, False), packet(2, 6, 7)],
                    [packet(1, 4, 5, False), packet(2, 0, 1)]):
            with self.subTest(log=log), self.assertRaises(ValueError):
                audit(log)

    def test_equal_receive_and_retry_time_is_not_earlier(self):
        log = [packet(1, 0, 20, False), packet(2, 20, 20)]
        self.assertEqual(audit(log)[1], {"tied": 100})

    def test_zero_service_is_valid_but_gaps_and_time_travel_are_not(self):
        self.assertEqual(breakdown((0, 1, 1, 2, 4, 6, 7, 9, 10)), (1, 0, 1, 2, 2, 1, 2, 1))
        for invalid in [(0, 1, 1), (0, 1, 1, 2, 3, 4, 5, 0, 7)]:
            with self.assertRaises(ValueError):
                breakdown(invalid)


if __name__ == "__main__":
    unittest.main()
