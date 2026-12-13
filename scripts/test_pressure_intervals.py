import unittest

from pressure_intervals import measured


class FrameStretch(unittest.TestCase):
    def setUp(self):
        self.departures = [dict(seq=str(i), at_us=str(200 * i), kind='original', frame='10')
                           for i in (1, 2, 3)]
        self.first = dict(seq='0', processed_us='900', arrivals='1:200000|2:204000')
        self.last = dict(seq='1', processed_us='1100', arrivals='3:NA')

    def test_only_a_reported_hole_completes_the_measurement(self):
        self.assertFalse(list(measured(self.departures, [self.first])))
        row, = measured(self.departures, [self.last, self.first])
        self.assertEqual((row['first_send_us'], row['last_send_us'], row['available_us'],
                          row['stretch_us'], row['missing']), (200, 600, 1100, 3600, 1))

    def test_reordered_receipts_use_the_receive_interval(self):
        arrived = dict(self.last, arrivals='3:196000')
        row, = measured(self.departures, [self.first, arrived])
        self.assertEqual((row['stretch_us'], row['missing']), (7600, 0))

    def test_too_few_receipts_supply_no_interval(self):
        hole = dict(self.first, arrivals='1:NA|2:200000')
        self.assertFalse(list(measured(self.departures, [hole, self.last])))
