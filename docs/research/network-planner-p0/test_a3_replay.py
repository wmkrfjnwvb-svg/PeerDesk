"""A3 配对归档、扩展条件和相对门槛。"""
import argparse
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import a3_replay as run


class ReplayTests(unittest.TestCase):
    def test_invalid_arguments_leave_no_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / 'new'
            args = ['a3_replay.py', str(out), '--binary', __file__, '--population-bin', __file__]
            for extra in [['--verify'], ['--jobs', '0'], ['--jobs', '-1']]:
                with patch('sys.argv', args + extra), patch('sys.stderr'), self.assertRaises(SystemExit):
                    run.main()
                self.assertFalse(out.exists())

    def test_resume_and_check_with_pause(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            key = '1234567890abcdef'
            source = out / 'inputs' / (key + '.world')
            source.parent.mkdir()
            source.write_text('decode_time zero\n')
            folder = out / 'on' / 'population' / key
            folder.mkdir(parents=True)
            for name in ('frames.csv', 'phases.csv'):
                (folder / name).write_text(name)
            manifest = dict(input=run.sha(source), binary='sim', temporal=True, policy=run.ON,
                            frames=run.sha(folder / 'frames.csv'), phases=run.sha(folder / 'phases.csv'))
            (folder / 'manifest.json').write_text(json.dumps(manifest))
            old = dict(case=key, input=manifest['input'], frames_sha=manifest['frames'],
                       phases_sha=manifest['phases'])
            args = argparse.Namespace(out=out, binary='missing-exe', digest='sim', verify=False)
            with patch.object(run.suite, 'assess', return_value=old):
                self.assertEqual(run.run_case(args, old, None), (None, old))
                args.verify = True
                (out / 'PAUSE').touch()
                with patch.object(run.time, 'sleep', side_effect=AssertionError('paused')):
                    self.assertEqual(run.run_case(args, old, None), (None, old))
                    (folder / 'frames.csv').write_text('corrupt')
                    with self.assertRaisesRegex(ValueError, 'changed frames'):
                        run.run_case(args, old, None)

    def test_known_results(self):
        old, trial = run.history()
        self.assertEqual((len(old), len(trial)), (430, 20))
        self.assertEqual(sum(int(r['freezes']) for r in old.values()), 4033)
        self.assertEqual(sum(int(r['capture_earlier']) for r in trial.values()), 1)
        self.assertTrue(run.clean(trial.values()))

    def test_replay_first_twenty_and_any_digest_change(self):
        old, trial = run.history()
        for key, row in trial.items():
            meta = dict(frames=row['frames_sha'], phases=row['phases_sha'])
            self.assertTrue(run.need_local(old[key], meta, True))
            self.assertEqual(run.need_local(old[key], meta, False), key == run.KEY)
            for name in meta:
                self.assertTrue(run.need_local(old[key], {**meta, name: 'bad'}, False))
            self.assertEqual(run.to_history(dict(row, before_binary='different'), old[key]), row)
            for name in ['before_frames', 'before_phases']:
                with self.assertRaisesRegex(ValueError, name):
                    run.to_history({**row, name: 'bad'}, old[key])

    def test_mismatch_and_regression(self):
        row = run.history()[1][run.KEY]
        for key in ['input', 'frames_sha', 'phases_sha', 'before_frames', 'before_phases']:
            with self.assertRaisesRegex(ValueError, key):
                run.compare_archive({**row, key: 'bad'}, row)
        for key in ['issues', 'capture_later', 'capture_lower', 'capture_lost']:
            self.assertFalse(run.clean([{**row, key: '1'}]))
        self.assertFalse(run.clean([dict(row, a_sent_bytes=str(int(row['b_sent_bytes']) + 1))]))
        self.assertFalse(run.clean([]))


if __name__ == '__main__':
    unittest.main()
