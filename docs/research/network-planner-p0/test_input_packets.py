import unittest

from input_packets import operations


def sample(*points):
    lines = ['sample=1,0,22000,8000,30,24000,54030,99.000000', 'mapping=1,5',
             'point=50,input_dequeued,0,0,3', 'point=31500,submit,5,4,7',
             'point=31600,submit,5,5,8', 'point=52000,receive,0,5,10',
             'point=52100,receive,0,4,11', 'point=52130,assembled,5,0,12']
    return list(operations(lines + list(points), count=1))[0]


class Packets(unittest.TestCase):
    def test_distinct_channels_and_reordered_video_packets(self):
        row = sample('point=100,input_submitted,0,4,4', 'point=21980,input_received,0,4,9')
        self.assertEqual((row['input_status'], row['video_status']), ('matched', 'matched'))
        costs = ('dequeue_us', 'send_us', 'uplink_us', 'inject_us')
        self.assertEqual([row[k] for k in costs], [50, 50, 21880, 20])
        self.assertEqual((row['first_video_seq'], row['to_packet_us'], row['to_pixel_us']),
                         (5, 52000, 54030))

    def test_host_spans_use_op_for_capture_and_frame_for_codec(self):
        steps = ['point=30100,read,1,0,1', 'point=30200,dispatched,5,0,1',
                 'point=30300,encode_start,5,0,1', 'point=31000,encode_end,5,0,1',
                 'point=31100,encoded_rx,5,0,1', 'point=31200,packed,5,0,1']
        row = sample(*steps)
        self.assertEqual(row['host_status'], 'matched')
        self.assertEqual((row['read_us'], row['encode_us'], row['down_us']), (70, 700, 20500))
        duplicate = sample(*steps, steps[1])
        self.assertEqual(duplicate['host_status'], 'ambiguous_dispatched')
        self.assertIsNone(duplicate['encode_us'])
        self.assertEqual(duplicate['to_packet_us'], 52000)

    def test_input_carrier_changed(self):
        row = sample('point=100,input_submitted,0,4,4', 'point=21980,input_received,0,5,9')
        self.assertEqual(row['input_status'], 'different_packet')
        self.assertIsNone(row['uplink_us'])
        self.assertEqual(row['to_packet_us'], 52000)

    def test_missing_input_submit(self):
        row = sample('point=21980,input_received,0,4,9')
        self.assertEqual(row['input_status'], 'missing_submitted')
        self.assertIsNone(row['uplink_us'])

    def test_repeated_input_submit_is_not_silently_overwritten(self):
        row = sample('point=100,input_submitted,0,4,4',
                     'point=250,input_submitted,0,5,5', 'point=21980,input_received,0,5,9')
        self.assertEqual(row['input_status'], 'ambiguous_submitted')
        self.assertIsNone(row['uplink_us'])

    def test_counter_mismatch_cannot_hide_a_missing_input(self):
        row = sample('point=100,input_submitted,2,4,4', 'point=21980,input_received,0,4,9')
        self.assertEqual(row['input_status'], 'missing_submitted')

    def test_repeated_video_identifier_is_not_a_timing_sample(self):
        row = sample('point=52050,receive,0,5,7')
        self.assertEqual(row['video_status'], 'ambiguous_video_seq')
        self.assertIsNone(row['to_packet_us'])

    def test_incomplete_clocks_and_repeated_operations_are_rejected(self):
        with self.assertRaises(ValueError):
            sample('mapping=1,6')
        with self.assertRaises(ValueError):
            list(operations(['sample=1,0,9,8,0,2,100,49.0'], count=1))

    def test_missing_kept(self):
        row = list(operations(['missing=1'], count=1))[0]
        self.assertEqual(row['video_status'], 'missing_pixel')
        self.assertIsNone(row['to_pixel_us'])


if __name__ == '__main__':
    unittest.main()
