"""Exercise checkpoint recovery and input identity without building a simulator."""
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import replay_suite as suite


class Restart(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / 'test.world'
        self.source.write_text('input')
        self.folder = self.root / 'lane' / 'sample'
        self.folder.mkdir(parents=True)

    def execute(self, binary='bin', policy='off'):
        task = 'lane', 'sample', self.source
        suite.replay('desktop_metrics', binary, policy, task, self.root, None)

    def simulate(self, argv, *, stdout, env, **kwargs):
        self.assertEqual(env['PEERDESK_SIM_PLANNER'], 'off')
        self.assertEqual(argv[-1], self.source)
        with argv[-2].open('x') as f:
            f.write('frames')
        stdout.write('phases')

    def test_restart_after_interruption_and_reuse(self):
        for filename in ('frames.tmp', 'frames.csv', 'phases.csv'):
            (self.folder / filename).write_text('partial')
        with patch.object(subprocess, 'run', side_effect=self.simulate) as run:
            self.execute()
            self.execute()
            run.assert_called_once()
        for stem in ('phases', 'frames'):
            self.assertEqual((self.folder / (stem + '.csv')).read_text(), stem)

    def test_failure_does_not_publish_a_checkpoint(self):
        def fail(*args, **kwargs):
            self.simulate(*args, **kwargs)
            raise subprocess.CalledProcessError(1, args[0])

        with patch.object(subprocess, 'run', side_effect=fail):
            with self.assertRaises(subprocess.CalledProcessError):
                self.execute()
        for f in ('manifest.json', 'frames.csv', 'phases.csv'):
            self.assertFalse((self.folder / f).exists())
        with patch.object(subprocess, 'run', side_effect=self.simulate):
            self.execute()

    def test_no_cross_policy_or_cross_build_reuse(self):
        with patch.object(subprocess, 'run', side_effect=self.simulate) as run:
            self.execute()
            for params in ({'binary': 'other'}, {'policy': 'scroll'}):
                with self.assertRaisesRegex(ValueError, 'incompatible'):
                    self.execute(**params)
            self.source.write_text('different input')
            with self.assertRaisesRegex(ValueError, 'incompatible'):
                self.execute()
            run.assert_called_once()

    def test_nonzero_decode_time_keeps_native_decoder(self):
        self.source.write_text('decode_time zero')
        self.assertTrue(suite.use_temporal(self.source))
        self.source.write_text('# decode_time zero\ndecode_time fixed/50013\n')
        with patch.object(subprocess, 'run', side_effect=self.simulate) as run:
            self.execute()
            self.assertNotIn('--temporal', run.call_args.args[0])
        suite.checked(self.folder, {'temporal': False})

    def test_either_output_corrupted(self):
        with patch.object(subprocess, 'run', side_effect=self.simulate):
            self.execute()
            for stem in ('phases', 'frames'):
                path = self.folder / (stem + '.csv')
                path.write_text('truncated')
                with self.assertRaisesRegex(ValueError, 'changed ' + stem):
                    self.execute()
                path.write_text(stem)


if __name__ == '__main__':
    unittest.main()
