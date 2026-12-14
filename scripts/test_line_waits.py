import unittest

from line_waits import waits, locate, traffic


class WaitTests(unittest.TestCase):
    def test_only_a_capture_after_input_can_end_a_wait(self):
        # 首图单记。第二次操作仍在等时，同源细化不能结束等待。
        shown = [(9, 0, 1), (18, 7, 2), (24, 17, 3), (38, 32, 4)]
        self.assertEqual(list(waits([0, 10, 15, 22, 30], shown)),
                         [(14, 10, 17, 24, 3), (8, 30, 32, 38, 4)])

    def test_input_at_display_time_belongs_to_the_next_turn(self):
        self.assertEqual(list(waits([0, 20], [(20, 0, 1), (30, 21, 2)])),
                         [(10, 20, 21, 30, 2)])

    def test_no_unobserved_frame_is_assigned_to_the_rounded_wait(self):
        shown = [(1990, 920, 2), (2060, 940, 3)]
        self.assertEqual(locate(shown, 1000, 2000, '1'), [(1990, 920, 2)])
        self.assertEqual(locate(shown, 1000, 2400, '1'), shown)
        self.assertEqual(locate(shown, 1000, 2400, '-'), [])
        self.assertEqual(locate(shown, 1000, 2400, '0'), [])

    def test_bytes_are_partitioned_and_checked_against_the_run(self):
        packets = [(0, 0, 'original', 103), (1, 2, 'rtx', 103),
                   (2, 4, 'parity', 117), (3, 6, 'probe', 45)]
        summary = dict(sent_bytes='368', retransmitted='1', probe_bytes='45')
        self.assertEqual(traffic(packets, summary)['rtx'], 103)
        with self.assertRaises(ValueError):
            traffic(packets[:-1], summary)


class ReleaseTests(unittest.TestCase):
    def test_recovered_reference_releases_a_newer_picture(self):
        from line_waits import release
        frames = [dict(frame_id='4', trigger_frame='2', shown_us='1200')]
        packets = [dict(seq='1', at_us='300', frame='2', kind='original'),
                   dict(seq='2', at_us='300', frame='2', kind='parity'),
                   dict(seq='3', at_us='800', frame='2', kind='rtx'),
                   dict(seq='4', at_us='900', frame='2', kind='rtx')]
        arrivals = {'1': 1250, '4': 1200}
        r = release(4, frames, packets, arrivals)
        self.assertEqual(r['trigger'], '2')
        self.assertEqual(r['initial_in_time'], 0)
        self.assertEqual(r['retry_in_time'], 1)
        self.assertEqual(r['retry_missing'], 1)
        self.assertEqual(r['arrival_at_display'], '4')

    def test_never_guess_a_release_frame(self):
        from line_waits import release
        with self.assertRaises(ValueError):
            release(1, [dict(frame_id='1', trigger_frame='NA', shown_us='1')], [], {})


class DivergenceTests(unittest.TestCase):
    def test_identical_prefix_with_a_missing_last_packet_is_not_equal(self):
        from line_waits import first_difference
        first = (0, 12, 'original', 818)
        last = (1, 14, 'parity', 1200)
        self.assertIsNone(first_difference([first], [first]))
        extra = first_difference([first], [first, last])
        self.assertEqual((extra['seq'], extra['frozen_kind'], extra['current_us']), (1, None, 14))
        lost = first_difference([first, last], [first])
        self.assertEqual((lost['seq'], lost['current_kind'], lost['frozen_B']), (1, None, 1200))
