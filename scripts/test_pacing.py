"""发送记录的时钟、批次和探测组必须分开核对。"""

import io
from pathlib import Path
import runpy
import unittest


HEADER = ("at_us,batch,seq,kind,group,frame,fragment,wire_bytes,rate_bps,queued_packets,"
          "tokens_before,tokens_ready,tokens_after\n")


def packets(*rows):
    return io.StringIO(HEADER + "".join(
        f"{at},{batch},{seq},{kind},{group},{frame},{frag},{size},800000,8,"
        f"{2**63-1 if batch == 1 else -3},1200,200\n"
        for seq, (at, batch, kind, group, frame, frag, size) in enumerate(rows)
    ))


class PacingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.analyze = staticmethod(runpy.run_path(str(Path(__file__).with_name("pacing.py")))["analyze"])

    def test_last_probe_and_original_share_batch_with_unrelated_same_time_packets(self):
        summary, (group,) = self.analyze(packets(
            (0, 1, "original", "NA", 3, 0, 800),
            (5, 2, "probe", 17, "NA", "NA", 1200),
            (8, 3, "probe", 17, "NA", "NA", 1200),
            (8, 3, "original", "NA", 3, 1, 1020),
            (8, 4, "rtx", "NA", 1, 3, 400),
            (8, 4, "parity", "NA", 3, 5, 200),
        ))
        self.assertEqual((summary["total_wire"], summary["probe_wire"]), (4820, 2400))
        self.assertEqual((summary["peak_us"], summary["peak_wire"], summary["peak_batch_wire"]),
                         (8, 2820, 2220))
        self.assertEqual((group["split_frame"], group["resume"], group["gap_us"]), (3, "batch", 8))
        self.assertEqual((group["tail_original"], group["tail_wire"], group["probe_wire"]),
                         (1, 2820, 2400))
        self.assertEqual(group["tokens_ready"], 1200)

    def test_same_tick_separate_batch_and_changed_frame_are_distinct(self):
        summary, (group,) = self.analyze(packets(
            (0, 1, "original", "NA", 9, 0, 400),
            (2, 2, "probe", 1, "NA", "NA", 1200),
            (2, 3, "original", "NA", 10, 0, 300),
        ))
        self.assertEqual(group["resume"], "same_us")
        self.assertIsNone(group["split_frame"])
        self.assertEqual(summary["peak_wire"], 1500)

    def test_only_repair_and_parity_at_tail_do_not_count_as_original(self):
        _, (first, second) = self.analyze(packets(
            (1, 1, "probe", 8, "NA", "NA", 1200),
            (1, 1, "rtx", "NA", 9, 0, 400),
            (1, 1, "parity", "NA", 9, 1, 200),
            (2, 2, "original", "NA", 9, 2, 300),
            (4, 3, "probe", 9, "NA", "NA", 1200),
        ))
        self.assertEqual((first["resume"], first["tail_original"]), ("later", 0))
        self.assertEqual(second["resume"], "unseen")

    def test_largest_burst_may_have_no_probe_and_probe_can_be_interleaved(self):
        summary, (group,) = self.analyze(packets(
            (0, 1, "original", "NA", 7, 0, 1020),
            (0, 1, "original", "NA", 7, 1, 1020),
            (1, 2, "probe", 1, "NA", "NA", 1200),
            (2, 3, "original", "NA", 7, 2, 440),
            (3, 4, "probe", 1, "NA", "NA", 1200),
            (3, 4, "original", "NA", 7, 3, 120),
        ))
        self.assertEqual(summary["peak_wire"], 2040)
        self.assertEqual((summary["peak_mixed_us"], summary["peak_mixed_wire"]), (3, 1320))
        self.assertEqual(group["tail_probe_wire"], 1200)
        self.assertEqual(group["inside_original"], 1)
        self.assertIsNone(group["gap_us"])

    def test_no_probe_is_valid_and_does_not_fabricate_a_group(self):
        summary, groups = self.analyze(packets((2, 1, "original", "NA", 1, 0, 440)))
        self.assertEqual(groups, [])
        self.assertEqual(summary["peak_wire"], 440)
        self.assertIsNone(summary["peak_mixed_us"])

    def test_packet_number_wraps_but_duplicate_or_missing_rows_are_rejected(self):
        probe = (3, 1, "probe", 7, "NA", "NA", 1200)
        rows = packets(probe, probe).getvalue().replace(",0,probe", ",4294967295,probe")
        wrapped = rows.replace(",1,probe", ",0,probe")
        self.assertEqual(self.analyze(io.StringIO(wrapped))[0]["packets"], 2)
        for invalid in (rows, rows.replace(",1,probe", ",4294967295,probe")):
            with self.assertRaises(ValueError):
                self.analyze(io.StringIO(invalid))

    def test_bad_input_cannot_produce_a_clean_result(self):
        probe = (3, 1, "probe", 7, "NA", "NA", 1200)
        for stream in (packets(), io.StringIO(HEADER + "0,1\n"),
                       packets((3, 1, "probe", "NA", "NA", "NA", 1200)),
                       packets(probe, (2, 2, *probe[2:])),
                       packets(probe, (4, 1, *probe[2:])),
                       packets(probe, (4, 3, *probe[2:]))):
            with self.assertRaises(ValueError):
                self.analyze(stream)


if __name__ == "__main__":
    unittest.main()
