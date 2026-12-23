"""Tests for the two-endpoint diagnostic log extractor."""
from pathlib import Path
import runpy
import unittest

observations = runpy.run_path(str(Path(__file__).with_name("peerdesk-stage-costs.py")))['observations']


class CostTests(unittest.TestCase):
    def test_missing_values_are_distinct_from_real_zero(self):
        prefix = '2026-12-23 15:12:46.456Z INFO  stats: '
        rows = list(observations([
            prefix + '接收同步耗时 次数/均值ns/最大ns receive_datagram=6/1333/25111 feedback_poll=0/NA/NA quic_rtt_us=39456',
            prefix + '本机到路由器 router_min_rtt_us=NA',
            prefix + '本机到路由器 router_min_rtt_us=0',
        ], 'controller'))
        self.assertEqual(rows[0], (1798038766456, 'controller', 'quic_rtt_us', 1, '', '', 39456))
        self.assertEqual(rows[1][2:], ('receive_datagram', 6, 1.333, 25.111, ''))
        self.assertEqual(rows[2][2:], ('feedback_poll', 0, '', '', ''))
        self.assertEqual(rows[3][3:], (0, '', '', ''))
        self.assertEqual(rows[4][3:], (1, '', '', 0))

    def test_only_known_stages_are_kept(self):
        prefix = '2026-12-23 15:12:46Z INFO  '
        rows = list(observations([
            prefix + 'stats: 发送同步耗时 feedback=2/5700/10000 cc_tick=8/50/250 private=8/12/36',
            prefix + 'other: feedback=8/100/200',
            'stats: feedback=2/150/180',
        ], 'host'))
        self.assertEqual([r[2] for r in rows], ['feedback', 'cc_tick'])


if __name__ == '__main__':
    unittest.main()
