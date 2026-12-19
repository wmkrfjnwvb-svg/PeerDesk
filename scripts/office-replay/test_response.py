import unittest

from response import coverage, split


class ResponseTiming(unittest.TestCase):
    def test_coverage_reports_superseded_and_missing_separately(self):
        changes = [0, 5, 10, 25_000, 40_000]
        shown = [(10, 0, 1, 30.), (20, 10, 2, 29.), (30_000, 25_000, 3, 28.)]
        rows = list(coverage(changes, shown, 60))
        self.assertEqual(rows, [(0, 2, 16667, False), (5, 2, 16667, False),
                                (10, 2, 16667, True), (25_000, 3, 33334, True),
                                (40_000, None, None, False)])

    def test_older_or_refined_source_cannot_pay_for_a_newer_change(self):
        rows = list(coverage([0, 8, 30],
                             [(1, 0, 1, 14.), (20, 0, 2, 40.), (33, 10, 3, 39.)], 0))
        self.assertEqual(rows, [(0, 1, 1, True), (8, 3, 33, True), (30, None, None, False)])

    def test_non_overlapping_intervals(self):
        frame = dict(frame_id='1', captured_us='10', encoded_us='21', first_send_us='23',
                     last_send_us='40', shown_us='76')
        decode = dict(enqueued_us='50', started_us='54', ready_us='70', queue_us='4',
                      service_us='16', wall_us='9999')
        stages = split(7, frame, decode, 85)
        self.assertEqual(list(stages.values()), [3, 11, 2, 27, 4, 16, 6, 9])
        self.assertEqual(sum(stages.values()), 85 - 7)
        with self.assertRaises(ValueError):
            split(7, frame, dict(decode, queue_us='1'), 85)
        with self.assertRaises(ValueError):
            split(7, frame, decode, 75)
