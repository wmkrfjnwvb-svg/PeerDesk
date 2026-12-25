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
