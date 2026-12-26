import unittest
from pathlib import Path

from decode_pair import compare, read


class DecodePair(unittest.TestCase):
    def setUp(self):
        self.rows = read(Path(__file__).parent / 'evidence/t22-slow-frames.csv')

    def pair(self, n):
        def select(side):
            return [r for r in self.rows if r['run'] == str(n) and r['side'] == side]
        return select('disabled'), select('enabled')

    def test_wall_time_below_floor_does_not_change_completion(self):
        result = compare(*self.pair(1), 50013)
        self.assertEqual(result['first_field'], 'same')
        self.assertEqual(result['before_max_gap_us'], result['after_max_gap_us'])

    def test_earlier_second_picture_can_increase_largest_gap(self):
        r = compare(*self.pair(2), 50013)
        self.assertEqual((r['first_frame'], r['first_field']), ('2', 'charged_us'))
        self.assertEqual((r['before_max_gap_us'], r['after_max_gap_us']), (484362, 490373))
        self.assertEqual(r['after_gap_frames'], '2-3')

    def test_missing_and_inconsistent_data_are_not_a_pass(self):
        a, b = self.pair(1)
        with self.assertRaises(ValueError):
            compare(a, b[:-1], 50013)
        with self.assertRaises(ValueError):
            compare(a, [dict(b[0], charged_us='0'), *b[1:]], 50013)
        with self.assertRaises(ValueError):
            compare(a, [dict(b[0], world_hash='other'), *b[1:]], 50013)

    def test_observed_display_must_match_decode_log(self):
        from decode_pair import verify_shown
        a, _ = self.pair(1)
        visible = [dict(event='shown', frame_id=r['frame_id'], at_us=r['ready_us'])
                   for r in a if r['shown'] == 'true']
        verify_shown(a, visible)
        for bad in (visible[1:], [visible[0]] + visible,
                    [dict(visible[0], at_us='1')] + visible[1:]):
            with self.assertRaises(ValueError):
                verify_shown(a, bad)
