import unittest

from latency_capture import HEADER, join


class CaptureJoin(unittest.TestCase):
    host = "capture_input_us=9/-2/3/8/10/11/18/1/1,10/-7/-2/3/5/6/13/0/1 ab_id=1234abce ab_group=B"
    ctrl = ("response_frame_us=6/88000,6/70000 omitted=0 response_ids=9/5/6,10/5/6 "
            "ab_id=1234abce ab_group=B host_ack=1")

    def test_repeated_archive_shared_frame_and_earlier_stamp(self):
        rows = list(join([self.ctrl, self.host] * 2))
        self.assertEqual(len(rows), 2)
        self.assertTrue(all(len(row) == len(HEADER) for row in rows))
        self.assertEqual(rows[0][2:7], [9, "matched", 5, 6, 88000])
        self.assertEqual(rows[0][-3:], [5, 2, 7])
        self.assertEqual(rows[1][3], "pre_input_picture")

    def test_missing_clock_mixed_group_and_conflict(self):
        host = self.host.replace("/3/8/", "/NA/8/")
        rows = list(join([host, self.ctrl, self.ctrl.replace("group=B", "group=A")]))
        self.assertEqual(rows[0][3], "controller_only")
        self.assertEqual(rows[2][-3:], [None, 2, 7])
        self.assertEqual(list(join([host]))[0][3], "host_only")
        self.assertEqual(list(join([self.host, host]))[0][3], "ambiguous")
        self.assertEqual(list(join([host.replace("1234abce", "00000000")]))[0][3], "ambiguous")

    def test_no_clock_guess_or_truncated_mapping(self):
        self.assertEqual(list(join(["response_frame_us=3/150 ab_id=1234abce ab_group=B"])), [])
        for line in [self.ctrl.replace("9/5/6", "9/5/7"), self.ctrl.replace(",10/5/6", ""),
                     self.host.replace("9/-2", "9")]:
            with self.assertRaises(ValueError):
                list(join([line]))


class CaptureStages(unittest.TestCase):
    host = CaptureJoin.host
    ctrl = (CaptureJoin.ctrl +
            " response_stages_us=6/88000/62000/11/12/13/25000/1000,6/70000/59000/11/12/13/10000/1000"
            " response_rx_us=10/6/1/2/3/4,9/6/0/24000/500/200 stages_omitted=2")

    def paired(self, lines):
        from latency_capture import STAGE_HEADER, with_stages
        return [dict(zip(STAGE_HEADER, row, strict=True)) for row in with_stages(iter(lines))]

    def test_stamped_and_shown_frames_are_distinct_and_duplicates_do_not_inflate_counts(self):
        a, b = self.paired([self.host, self.ctrl] * 2)
        self.assertEqual((a['seq'], a['stamp_frame'], a['shown_frame']), (9, 5, 6))
        self.assertEqual((a['queue_us'], b['queue_us']), (24000, 2))
        self.assertEqual((a['crossing_60ms'], b['crossing_60ms']), ('before_packet', 'receive'))
        self.assertEqual((a['stamp_encode_us'], a['details_omitted']), (13, 2))
        self.assertEqual(b['pairing'], 'pre_input_picture')

    def test_missing_and_conflicting_details_are_not_inferred(self):
        rows = self.paired([self.host, CaptureJoin.ctrl])
        self.assertTrue(all(r['to_packet_us'] is None for r in rows))
        columns = self.paired([self.host, self.ctrl, self.ctrl.replace('24000', '23000')])
        self.assertEqual(columns[0]['rx_pairing'], 'ambiguous')
        self.assertIsNone(columns[0]['queue_us'])
        self.assertEqual(columns[1]['rx_pairing'], 'matched')
        bad = self.ctrl.replace('88000/62000', '87000/61000')
        self.assertEqual(self.paired([self.host, bad])[0]['rx_pairing'], 'conflict')

    def test_deadline_boundary_and_incomplete_clock(self):
        line = self.ctrl.replace('62000/11/12/13/25000', '60000/11/12/13/27000')
        self.assertEqual(self.paired([line])[0]['crossing_60ms'], 'receive')
        line = line.replace('59000/11/12/13/10000/1000', '59000/11/12/13/1000/10000')
        self.assertEqual(self.paired([line])[1]['crossing_60ms'], 'present')
        bad = self.ctrl.replace('62000/11/12/13/25000', '60000/11/12/13/25000')
        self.assertEqual(self.paired([bad])[0]['crossing_60ms'], 'inconsistent')

    def test_old_single_response_preserves_unknown_receiver_breakdown(self):
        line = ("response_frame_us=12/60000 response_ids=8/11/12 "
                "slowest_frame_us=12/60000/58000/9/7/13/1000/1000 "
                "ab_id=1234abce ab_group=A host_ack=0")
        r, = self.paired([line])
        self.assertEqual((r['pairing'], r['rx_pairing']), ('controller_only', 'stages_only'))
        self.assertEqual((r['queue_us'], r['crossing_60ms']), ('', 'within'))
