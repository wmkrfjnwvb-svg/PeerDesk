import unittest

from latency_rx import HEADER, window


class Receiver(unittest.TestCase):
    def test_shared_display_and_late_stamp_join_by_actual_frame(self):
        line = ('ab_id=abbaccdd ab_group=B host_ack=1 response_ids=3/91/93,4/92/93 '
                'response_stages_us=93/75010/74000/11/21/30/1000/10,93/69010/68000/10/5/7/1000/10 '
                'response_rx_us=4/93/0/200/710/80,3/93/0/200/710/80 stages_omitted=5')
        rows = list(window(line))
        self.assertEqual([r[3:7] for r in rows], [[3, 91, 93, 75010], [4, 92, 93, 69010]])
        for row in rows:
            self.assertEqual(len(row), len(HEADER))
            self.assertEqual(row[10:], [0, 200, 710, 80, 10, 5])
        with self.assertRaises(ValueError):
            list(window(line.replace('3/93/0', '3/91/0')))
        with self.assertRaises(ValueError):
            list(window(line.replace('93/75010', '91/75010')))

    def test_old_and_partial_logs_distinguish_unknown_from_zero(self):
        line = ('ab_id=abbaccdd ab_group=A host_ack=0 response_ids=3/91/93 '
                'slowest_frame_us=93/75010/74000/11/21/30/1000/10')
        self.assertEqual(list(window(line))[0][10:15], [''] * 5)
        self.assertEqual(list(window(line + ' response_rx_us=3/93/0/0/1001/0'))[0][10:15],
                         [0, 0, 1001, 0, -1])
        with self.assertRaises(ValueError):
            list(window(line + ' response_rx_us=3/93/0/0'))
        with self.assertRaises(ValueError):
            list(window(line + ' response_rx_us=3/93/0/0/1001/0,3/93/1/0/1000/0'))
