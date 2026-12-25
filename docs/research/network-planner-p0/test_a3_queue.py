import unittest
from a3_queue import audit


class QueueTests(unittest.TestCase):
    def test_empty_and_high_reset_the_pair_even_with_large_true_backlog(self):
        result = audit(dict(recv_Bps=rate, queue_us=queue, true_queue_us=60000)
                       for rate, queue in [(1, 0), (0, 0), (1, 0), (1, 16667),
                                           (1, 16666), (1, 0)])
        self.assertEqual(result['low_but_high'], 5)
        self.assertEqual(result['empty_low_but_high'], 1)
        self.assertEqual(result['pair_low_but_high'], 1)

    def test_no_pair_carries_between_sessions(self):
        for _ in range(2):
            one = audit([dict(recv_Bps='1', queue_us='0', true_queue_us='59999')])
            self.assertEqual((one['high'], one['pair_low']), (0, 0))
