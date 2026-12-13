"""Validate the optional startup set against the frozen WAN inputs."""
import csv
import hashlib
import importlib.util
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / 'mmsys_start400.py'
BANK = HERE.parent / 'crates/e2e/traces/mmsys24'


class Startup400(unittest.TestCase):
    def test_generation(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / 'extended'
            subprocess.run([sys.executable, '-I', SCRIPT, folder], check=True)
            with (folder / 'manifest.csv').open() as f:
                rows = list(csv.DictReader(f))
            self.assertEqual(len(rows), 400)
            self.assertTrue(all(r['split'] == 'dev' and r['source'] == 'mmsys24'
                                and r['capacity_case'] == r['loss_case'] for r in rows))
            with (BANK / 'cases.csv').open() as f:
                self.assertEqual([r['capacity_case'] for r in rows[:75]],
                                 [r['case'] for r in csv.DictReader(f)])
            # Reconstruct the original 75-world digest including its manifest.
            digest = hashlib.sha256()
            for name in sorted(r['file'] for r in rows[:75]) + ['manifest.csv']:
                data = (folder / name).read_bytes()
                if name == 'manifest.csv':
                    data = b''.join(data.splitlines(keepends=True)[:76])
                digest.update(name.encode() + b'\0' + hashlib.sha256(data).digest())
            self.assertEqual(digest.hexdigest(), runpy.run_path(str(HERE / 'mmsys_suite.py'))['LANES']['wan'][0])
            check = runpy.run_path(str(SCRIPT))['verify']
            (folder / rows[-1]['file']).write_text('damaged')
            with self.assertRaisesRegex(ValueError, 'digest'):
                check(folder)

    @unittest.skipUnless(importlib.util.find_spec('numpy'), 'reselection needs NumPy')
    def test_reselect_from_development_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'selection.csv'
            ns = runpy.run_path(str(HERE / 'select_mmsys_start400.py'))
            ns['write_selection'](path)
            self.assertEqual(path.read_text(), (BANK / 'start400.csv').read_text())
            with self.assertRaises(FileExistsError):
                ns['write_selection'](path)

    def test_invalid_list(self):
        with tempfile.TemporaryDirectory() as tmp:
            f = Path(tmp) / 'ids.csv'
            f.write_text('case\nms24-00098\n')
            with self.assertRaisesRegex(ValueError, 'selection'):
                runpy.run_path(str(SCRIPT))['read_ids'](f)

if __name__ == "__main__":
    unittest.main()
