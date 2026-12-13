import unittest

from pair_receipts import intervals


class CheckInterval(unittest.TestCase):
    def setUp(self):
        self.original = dict(at_us='21499785', frame='214', kind='original', seq='611',
                             batch='282', wire_bytes='588')
        self.check = dict(self.original, kind='parity', seq='612', wire_bytes='594')
        self.a = dict(seq='486', processed_us='21568600', arrivals='611:21533000')
        self.b = dict(seq='487', processed_us='21586169', arrivals='612:21542750')

    def test_later_processing_determines_availability_in_either_order(self):
        row, = intervals([self.original, self.check], [self.b, self.a])
        self.assertEqual((row['available_us'], row['gap_us'], row['split'], row['bps']),
                         (21586169, 9750, 1, 475200))

    def test_no_synthetic_acknowledgements(self):
        for change in [dict(processed_us='NA'), dict(arrivals='612:NA'), dict(arrivals='')]:
            reports = [self.a, dict(self.b, **change)]
            self.assertEqual(list(intervals([self.original, self.check], reports)), [])

    def test_multiple_originals_do_not_count(self):
        extra = dict(self.original, seq='610')
        self.assertEqual(list(intervals([extra, self.original, self.check], [self.a, self.b])), [])

    def test_the_first_missing_receipt_cannot_be_rewritten(self):
        hole = dict(self.a, seq='482', processed_us='21560000', arrivals='611:NA')
        self.assertEqual(list(intervals([self.original, self.check], [self.a, hole, self.b])), [])
