import unittest

from a3_arrivals import index, split


class Arrivals(unittest.TestCase):
    wait = dict(start_us=10, stop_us=210010, wait_us=210000, frame_id='3', capture_us=20)
    frames = {'3': dict(captured_us=20, first_send_us=30, shown_us=210010, payload_bytes=111,
                        retry_bytes=111, parity_bytes=110, link_lost=0)}
    pacing = [dict(seq=i, kind=k, at_us=at, frame='3') for i, (k, at) in
              enumerate([('probe', 20), ('original', 30), ('parity', 40), ('rtx', 10500)])]

    def test_first_arrival_includes_parity_but_not_probe_or_duplicate(self):
        events = [dict(seq=i, arrived_us=t) for i, t in
                  [(0, 100010), (2, 200010), (1, 200012), (2, 207000)]]
        result = split(self.wait, self.frames, index(self.pacing, events))
        self.assertEqual((result['crossing'], result['kind'], result['originals']),
                         ('display', 'parity', 1))
        result = split(self.wait, self.frames, index(self.pacing, [dict(seq=3, arrived_us=200011)]))
        self.assertEqual((result['crossing'], result['kind']), ('arrival', 'rtx'))

    def test_missing_and_inconsistent_timelines(self):
        self.assertEqual(split(dict(self.wait, frame_id=''), {}, None), {'crossing': 'phase_end'})
        with self.assertRaises(ValueError):
            index(self.pacing * 2, [])
        with self.assertRaises(ValueError):
            index(self.pacing, [dict(seq=1, arrived_us=10)])
        with self.assertRaises(ValueError):
            split(self.wait, self.frames, index(self.pacing, [dict(seq=2, arrived_us=230000)]))
