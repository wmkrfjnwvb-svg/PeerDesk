"""按交网和已处理反馈重放，不用接收端实到时钟代替回程。"""
import unittest
from unreported_wire import replay, verify


def packet(seq, at, kind="original"):
    return dict(at_us=str(at), kind=kind, wire_bytes="7", seq=str(seq))


def report(seq, entries, processed):
    return dict(seq=str(seq), arrivals=entries, processed_us=str(processed))


def point(at, **overrides):
    row = dict(at_us=str(at), interval_us="4", original_bytes="0", other_media_bytes="0",
               retry_bytes="0", probe_bytes="0", older_bytes="0", previous_path_bytes="0")
    return dict(row, **overrides)


class WireTests(unittest.TestCase):
    def test_boundary_before_sends_and_feedback_even_when_receiver_saw_it_earlier(self):
        tx = [packet(1, 0), packet(2, 1, "rtx")]
        rx = [report(1, "1:0|2:NA", 2), report(2, "2:10", "NA")]
        wire = [point(1, original_bytes="7"),
                point(2, original_bytes="7", retry_bytes="7"), point(3)]
        self.assertEqual(list(replay(tx, rx, wire)), wire)

    def test_interval_excludes_edge_and_probe_does_not_count_as_media(self):
        sent = [packet(0, 0), packet(1, 1, "probe"), packet(2, 2, "parity")]
        wire = [point(4, older_bytes="7", other_media_bytes="7", probe_bytes="7")]
        self.assertEqual(list(replay(sent, [], wire)), wire)

    def test_retention_changes_only_on_submission(self):
        sent = [packet(1, 0), packet(2, 10_000_001)]
        wire = [point(10_000_001, older_bytes="7"), point(10_000_002, original_bytes="7")]
        self.assertEqual(list(replay(sent, [], wire)), wire)

    def test_unknown_path_missing_trace_or_mismatch_rejects(self):
        for wire in ([], [point(1, previous_path_bytes="5")], [point(1, retry_bytes="1")],
                     [point(2)], [point(1, interval_us="NA")]):
            with self.subTest(wire=wire), self.assertRaises(ValueError):
                verify([], [], [dict(at_us="1")], wire)
