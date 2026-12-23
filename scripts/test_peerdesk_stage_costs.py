"""Tests for the two-endpoint diagnostic log extractor."""
from pathlib import Path
import runpy
import unittest

extractor = runpy.run_path(str(Path(__file__).with_name("peerdesk-stage-costs.py")))
observations = extractor['observations']
large_frames = extractor['large_frames']
admission_windows = extractor['admission_windows']
fragment_windows = extractor['fragment_windows']
probe_windows = extractor['probe_windows']


class CostTests(unittest.TestCase):
    def test_probe_train_preserves_missing_data_and_distinct_frames(self):
        line = ('2026-12-23 15:12:46.456Z INFO  stats: 探测交网 group=1073741825 target_bps=4200000 '
                'packets=16 first_us=10 last_us=19 queued_first=0 queued_last=3 with_credit=1 '
                'ready=3/12 next=2/4/21')
        missing = line.replace('3/12', 'NA').replace('2/4/21', 'NA')
        rows = list(probe_windows([line, missing], 'host'))
        self.assertEqual(rows[0], (1798038766456, 1073741825, 4200000, 16, 10, 19, 0, 3, 1, 3, 12, 2, 4, 21))
        self.assertEqual(len(rows[0]), len(extractor['PROBE_HEADER']))
        self.assertEqual(rows[1][-5:], ('', '', '', '', ''))
        self.assertEqual(list(probe_windows([line], 'controller')), [])
        self.assertEqual(list(observations([line], 'host')), [])
        invalid = [line + 'x', line.replace('stats:', 'other:'), line.replace('packets=16', 'packets=0'),
                   line.replace('credit=1', 'credit=17'), line.replace('first_us=10', 'first_us=20'),
                   line.replace('3/12', '3/20'), line.replace('3/12', '0/12'), line.replace('3/12', '3/9'),
                   line.replace('2/4/21', '2/65535/21'), line.replace('2/4/21', '2/4/18'),
                   line.replace('2/4/21', '2/4/1000020')]
        self.assertEqual(list(probe_windows(invalid, 'host')), [])

    def test_submission_gap_keeps_the_same_pair_and_distinguishes_unknown_due(self):
        line = ('2026-12-23 15:12:46.456Z INFO  stats: 原片间隔 count=2 over_tick=1 frame=7 '
                'index=0 at_us=10 gap_us=8000 same_batch=0 between_us=7990 due_us=290 '
                'input_us=7000 pickup_us=100 other=0')
        rows = list(fragment_windows([line, line.replace('290 ', '0 '),
                                      line.replace('290 ', 'NA ').replace('other=0', 'other=1')], 'host'))
        self.assertEqual(rows[0], (1798038766456, 2, 1, 7, 0, 10, 8000, 0, 7990, 290, 7000, 100, 0))
        self.assertEqual(len(rows[0]), len(extractor['GAP_HEADER']))
        self.assertEqual([r[9] for r in rows], [290, 0, ''])
        self.assertEqual(list(fragment_windows([line], 'controller')), [])
        self.assertEqual(list(observations([line], 'host')), [])
        invalid = [line + 'x', line.replace('over_tick=1', 'over_tick=3'), line.replace('other=0', 'other=1'),
                   line.replace('batch=0', 'batch=1'), line.replace('7990', '8001'), line.replace('7990', '7099'),
                   line.replace('index=0', 'index=65535'), line.replace('stats:', 'other:')]
        self.assertEqual(list(fragment_windows(invalid, 'host')), [])

    def test_zero_gap_inside_one_batch_is_valid(self):
        line = ('2026-12-23 15:12:46Z INFO  stats: 原片间隔 count=1 over_tick=0 frame=4 '
                'index=2 at_us=5000 gap_us=0 same_batch=1 between_us=0 due_us=NA '
                'input_us=0 pickup_us=0 other=0')
        self.assertEqual(list(fragment_windows([line], 'host'))[0][6:], (0, 1, 0, '', 0, 0, 0))
        self.assertEqual(list(fragment_windows([line.replace('=NA', '=0')], 'host')), [])

    def test_admission_preserves_one_dispatch_and_checks_the_sum(self):
        line = ('2026-12-23 15:12:46.456Z INFO  stats: 画面变化待编 count=2 sum_us=51 merged=1 '
                'frame=12 first_us=10 latest_us=30 slow_us=41 slow_merged=1 gates_us=7/17/11/0/0/0/6')
        rows = list(admission_windows([line], 'host'))
        self.assertEqual(rows, [(1798038766456, 2, 51, 1, 12, 10, 30, 41, 1, 7, 17, 11, 0, 0, 0, 6)])
        self.assertEqual(len(rows[0]), len(extractor['ADMISSION_HEADER']))
        self.assertEqual(list(observations([line], 'host')), [])
        self.assertEqual(list(admission_windows([line], 'controller')), [])
        invalid = [line + '/0', line[:-1], line.replace('17/', '18/'), line.replace('stats:', 'other:'),
                   line.replace('count=2', 'count=0'), line.replace('frame=12', 'frame=0'),
                   line.replace('=51 ', '=83 '), line.replace('=51 ', '=40 '),
                   line.replace('=30 ', '=52 '), line.replace('=10 ', '=31 '),
                   line.replace('slow_merged=1', 'slow_merged=0'), line.replace('merged=1 ', 'merged=0 ', 1)]
        self.assertEqual(list(admission_windows(invalid, 'host')), [])

    def test_admission_zero_and_legacy_absence_are_distinct(self):
        prefix = '2026-12-23 15:12:46Z INFO  stats: '
        line = (prefix + '画面变化待编 count=1 sum_us=0 merged=0 frame=4 first_us=9 latest_us=9 '
                'slow_us=0 slow_merged=0 gates_us=0/0/0/0/0/0/0')
        rows = list(admission_windows([prefix + 'feedback=0/NA/NA', line,
                                       line.replace('merged=0', 'merged=1')], 'host'))
        self.assertEqual([row[1:9] for row in rows],
                         [(1, 0, 0, 4, 9, 9, 0, 0), (1, 0, 1, 4, 9, 9, 0, 1)])

    def test_completed_datagram_samples_keep_their_own_denominators(self):
        line = ('2026-12-23 15:12:46.456Z INFO  stats: 接收同步耗时 次数/均值ns/最大ns '
                'receive_datagram=302/711/32216 feedback_poll=8/3070/9698 quic_rtt_us=21230 '
                'receive_single_ready=12/2189/32216 receive_large_ready=1/32216/32216')
        rows = {row[2]: row[3:] for row in observations([line], 'controller')}
        self.assertEqual(rows['receive_datagram'], (302, 0.711, 32.216, ''))
        self.assertEqual(rows['receive_single_ready'], (12, 2.189, 32.216, ''))
        self.assertEqual(rows['receive_large_ready'], (1, 32.216, 32.216, ''))
        self.assertEqual(len(rows), 5)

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

    def test_capture_waits_preserve_the_single_slowest_observation(self):
        line = ('2026-12-23 15:12:46Z INFO  stats: 采集 新画面 3 帧；输入后采集 '
                '次数/等读取/等就绪/处理发布/会话取走 合计us=2/5/9/4/7 最慢同次us=5/4/3/1')
        rows = {r[2]: r[3:] for r in observations([line], 'host')}
        self.assertEqual(rows['capture_total'], (2, 12.5, 13, ''))
        self.assertEqual(rows['capture_wait_ready'], (2, 4.5, '', ''))
        self.assertEqual(rows['slowest_capture_wait_ready'], (1, 4, '', ''))
        self.assertEqual(len(rows), 9)
        self.assertEqual(list(observations([line], 'controller')), [])
        self.assertEqual(list(observations([line.replace('us=2/', 'us=0/'), line + '/8'], 'host')), [])

    def test_large_frame_reports_distinguish_an_empty_queue_from_an_idle_tail(self):
        line = ('2026-12-23 15:12:46Z INFO  stats: 大帧发送缓冲 frame=42 payload_bytes=124000 '
                'first_us=444444 pacer_us=160 submit_us=25300 before_bytes=0 after_bytes=8282 next=')
        rows = list(large_frames([line + '43/1234/0', line + 'NA'], 'host'))
        self.assertEqual(rows[0][1:], (42, 124000, 444444, 160, 25300, 0, 8282, 43, 1234, 0))
        self.assertEqual(rows[1][-3:], ('', '', ''))
        self.assertEqual(len(rows[0]), len(extractor['BURST_HEADER']))
        self.assertEqual(list(observations([line + 'NA'], 'host')), [])
        self.assertEqual(list(large_frames([line + 'NA'], 'controller')), [])
        self.assertEqual(list(large_frames([line + suffix for suffix in
                         ('NA/0', '7/8', '9/1000001/3', '0/10/7', '7/11/3/5')], 'host')), [])

    def test_packetization_preserves_old_schema_and_distinguishes_no_parity_from_missing(self):
        extract = extractor['packetization_windows']
        line = ('2026-12-23 15:12:46Z INFO  stats: 大帧发送缓冲 frame=42 payload_bytes=124000 '
                'first_us=444444 pacer_us=160 submit_us=25300 before_bytes=0 after_bytes=8282 next=')
        legacy = line + '43/1234/0'
        new = legacy + ' finish_ns=420123 data_parts=107 parity_parts=16 fec=rs'
        xor = line + 'NA finish_ns=0 data_parts=257 parity_parts=8 fec=xor'
        no_parity = line + 'NA finish_ns=17 data_parts=257 parity_parts=0 fec=rs'
        rows = list(extract([legacy, new, xor, no_parity], 'host'))
        self.assertEqual(len(rows), 3)
        self.assertEqual(len(rows[0]), len(extractor['PACKETIZATION_HEADER']))
        self.assertEqual(rows[0][1:], (42, 124000, 444444, 160, 25300, 0, 8282, 43, 1234, 0,
                                       420123, 107, 16, 'rs'))
        self.assertEqual(rows[1][-7:], ('', '', '', 0, 257, 8, 'xor'))
        self.assertEqual(rows[2][-4:], (17, 257, 0, 'rs'))
        self.assertEqual(list(large_frames([legacy, new], 'host')), [rows[0][:-4]] * 2)
        self.assertEqual(list(extract([new], 'controller')), [])
        self.assertEqual(list(extract([new[:-2], new + '1', xor.replace('xor', 'rs'),
                                       new.replace('107', '0'), new.replace('107', '65536'),
                                       new.replace('420123', str(2**64)), new.replace('107', '15'),
                                       new.replace('1234/0', '1234/0 other=7')], 'host')), [])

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
