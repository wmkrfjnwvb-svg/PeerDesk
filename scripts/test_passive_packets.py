"""反例只输入发送端截至查询时刻实际收到的消息。"""

import io
from pathlib import Path
import runpy
import unittest


def batch(kinds="original original parity", at=100, batch_id=1):
    return [f"{at},{batch_id},{i},{kind},{7 if kind == 'probe' else 'NA'},"
            f"5,{1 if i == 1 else 0},{n},300000,3,0,4800,0\n"
            for i, (kind, n) in enumerate(zip(kinds.split(), (1194, 145, 1200)))]


class PassiveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.read = staticmethod(runpy.run_path(str(Path(__file__).with_name("passive_packets.py")))["read"])

    def observations(self, packets=None, reported="1000,0:250|1:2500|2:19500", at=2000):
        wire = io.StringIO("at_us,batch,seq,kind,group,frame,fragment,wire_bytes,rate_bps,"
                           "queued_packets,tokens_before,tokens_ready,tokens_after\n"
                           + "".join(packets or batch()))
        feedback = io.StringIO("processed_us,arrivals\n" + reported + "\n")
        return self.read(wire, feedback, at)

    def test_complete_wire_group_and_original_window_are_different(self):
        before = self.observations()
        self.assertEqual(len(before["passive"]), 1)
        self.assertEqual(before["passive"][0]["bps"], 551794)
        self.assertIsNone(before["original_bps"])
        self.assertEqual(self.observations(at=500100)["passive"], [])

    def test_probe_and_retry_never_replace_the_first_parity(self):
        for kind in ("probe", "rtx", "original"):
            self.assertEqual(self.observations(batch(f"original original {kind}"))["passive"], [])

    def test_same_tick_separate_batches_cannot_be_joined(self):
        self.assertEqual(self.observations(batch()[:2] + batch(batch_id=2)[2:])["passive"], [])

    def test_unseen_missing_late_duplicate_or_batched_do_not_certify(self):
        for report in ("NA,0:250|1:2500|2:19500", "1000,0:250|1:2500\n2001,2:19500",
                       "1000,0:250|1:2500|2:NA\n1500,2:19500", "1000,0:250|1:250|2:19500",
                       "1000,0:250|1:500|2:750", "1000,0:250|1:5500|2:3500"):
            with self.subTest(report=report):
                self.assertEqual(self.observations(reported=report)["passive"], [])

    def test_old_packets_confirmed_late_do_not_refresh_a_window(self):
        self.assertEqual(self.observations(reported="500101,0:250|1:2500|2:19500",
                                           at=500102)["passive"], [])

    def test_three_originals_only_use_original_bytes_and_clocks(self):
        packets = [
            f"{10000*i},{i+1},{i},original,NA,{i+1},0,1000,300000,1,0,4800,3800\n"
            for i in range(3)
        ]
        plain = self.observations(packets, "50000,0:500|1:10500|2:20500", 60000)
        mixed = self.observations(packets + [
            "30000,4,3,probe,77,NA,NA,1200,300000,1,0,4800,4800\n",
            "40000,5,4,rtx,NA,1,0,1000,300000,1,0,4800,3800\n",
        ], "50000,0:500|1:10500|2:20500|3:30500|4:40500", 60000)
        self.assertEqual(plain["original_bps"], 790123)
        self.assertEqual(mixed["original_bps"], plain["original_bps"])
        self.assertEqual(mixed["passive"], [])
        self.assertEqual(mixed["counts"], {"original": 3, "rtx": 1, "probe": 1})

    def test_another_frame_does_not_prove_a_high_wire_rate(self):
        rows = batch()
        rows[1] = rows[1].replace(",5,1,", ",4,1,")
        self.assertEqual(self.observations(rows)["passive"], [])

    def test_a_live_cutoff_separates_a_delayed_report_from_negative_delivery(self):
        partial = "1000,0:250|1:2500"
        report = partial + "\n2000,2:19500"
        before = self.observations(reported=report)
        self.assertEqual((before["pending"], before["missing"]), (1, 0))
        completed = self.observations(reported=report, at=2001)
        self.assertEqual(completed["passive"][0]["available_us"], 2000)
        failed = self.observations(reported=partial + "\n1500,2:NA")
        self.assertEqual((failed["pending"], failed["missing"]), (0, 1))
