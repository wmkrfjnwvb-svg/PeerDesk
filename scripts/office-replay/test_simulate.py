import csv
import gzip
import tempfile
import unittest
from pathlib import Path
from display import latest
from simulate import seconds, session


class Replay(unittest.TestCase):
    def test_display_rounding_and_no_idle_repeats(self):
        self.assertEqual(latest([0, 1, 39999, 40000, 40001, 1_000_000], 25),
                         dict(hz=25, inputs=6, visible=4, coalesced=2, wait95_ms=39.999))
        for hz in (15, 25, 30, 60):
            self.assertEqual(latest([0, 2_000_000], hz)['visible'], 2)
        with self.assertRaises(ValueError):
            latest([10000, 1], 30)

    def test_controller_service_mismatch(self):
        rows = [('V', (i*40000, i, 1, 40000, 0, 0)) for i in range(60)]
        _, tests = session(['C','Controller',60,0,0,0], rows+[('E', (0,))])
        self.assertEqual(tests[0]['decoder_wait95'], 0)
        self.assertGreater(tests[1]['over100'], 0)
        self.assertGreater(tests[2]['over100'], tests[1]['over100'])

    def test_no_partial_recordings(self):
        row, tests = session(['H','Host',60,0,0,0], [('G',(0,)), ('E',(1,))])
        self.assertEqual(row['complete'], 0)
        self.assertFalse(tests)

    def test_no_carry_over_long_gap_or_between_series(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'series.gz'
            with gzip.open(path, 'wt') as f:
                w = csv.writer(f)
                w.writerow(['series','side','elapsed_ms','video_kbps','wire_kbps'])
                w.writerows([[1,0,t,0,16000] for t in [0,1000,3001]])
                w.writerow([2,1,0,100,''])
            rows = list(seconds(path))
            self.assertEqual((rows[0]['runs'], rows[0]['peak_ms']), (2, 2000))
            self.assertEqual(rows[2]['peak_ms'], 0)
