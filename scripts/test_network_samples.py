"""Offline checks for the public measurement pack, independent of the simulator."""
from collections import Counter
import csv
import gzip
import shutil
from pathlib import Path
import runpy
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('pack_network_samples.py')
BANK = SCRIPT.resolve().parent.parent / 'crates/e2e/traces/measurements'


def rows(name):
    with gzip.open(BANK / 'data' / (name + '.csv.gz'), 'rt', encoding='ascii') as f:
        yield from csv.DictReader(f)


class Samples(unittest.TestCase):
    def test_source_hash_and_inventory(self):
        api = runpy.run_path(str(SCRIPT))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'changed'
            path.write_bytes(b'untrusted')
            with self.assertRaises(ValueError):
                api['check_input'](path, '9', 'bad')
            with self.assertRaises(ValueError):
                api['check_input'](path, '1', 'bad')
        api['verify'](BANK / 'data')

    def test_rejects_missing_or_changed_files(self):
        verify = runpy.run_path(str(SCRIPT))['verify']
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / 'data'
            with self.assertRaisesRegex(ValueError, 'inventory'):
                verify(root)
            shutil.copytree(BANK / 'data', root)
            with gzip.open(root / 'target-x.csv.gz', 'wb') as f:
                f.write(b'changed input')
            with self.assertRaisesRegex(ValueError, 'changed measurement'):
                verify(root)

    def test_cellular_inputs(self):
        counts = Counter((r['flow'], r['direction']) for r in rows('target-x'))
        self.assertEqual(len(counts), 20)
        self.assertEqual(set(counts.values()), {3000})
        self.assertTrue(any(float(r['mbps']) == 0 for r in rows('target-x')))
        runs = Counter((r['experiment'], r['flow']) for r in rows('smart-ez'))
        self.assertEqual(Counter(runs.values()), {60: 579, 58: 1})
        cells = list(rows('rome'))
        self.assertEqual(len({r['run'] for r in cells}), 20)
        self.assertTrue(any(r['rtt_ms'] == '' for r in cells))
        self.assertTrue(any(r['lte_change'] == '1' for r in cells))

    def test_satellite_inputs(self):
        probes = list(rows('victoria-rtt'))
        rates = list(rows('victoria-dl'))
        self.assertEqual({r['run'] for r in probes}, {r['run'] for r in rates})
        self.assertTrue(any(r['lost'] != 'false' and not r['rtt_ns'] for r in probes))
        self.assertTrue(any(r['rtt_ns'] for r in probes))
        self.assertTrue(all(float(r['end_s']) > float(r['start_s']) for r in rates))
        self.assertEqual(len(list(rows('texas'))), 1000)
        self.assertEqual(len(list(rows('athens-rtt'))), 17714)
        self.assertEqual(len(list(rows('athens-throughput'))), 1772)
        self.assertTrue(any(not r['iperf_ul_mbps'] for r in rows('athens-throughput')))
        self.assertGreater(sum(1 for _ in rows('by-sa/brisbane')), 200000)

    def test_no_network_identifiers_or_capacity_fields(self):
        with (BANK / 'catalog.csv').open() as f:
            entries = list(csv.DictReader(f))
        self.assertEqual(len(entries), 9)
        for entry in entries:
            self.assertEqual(entry['license'] == 'cc-by-sa-4.0', entry['series'].startswith('by-sa/'))
            header = next(rows(entry['series']))
            self.assertFalse({'ip', 'longitude', 'latitude', 'rate_bps', 'capacity', 'target'} & header.keys())


if __name__ == '__main__':
    unittest.main()
