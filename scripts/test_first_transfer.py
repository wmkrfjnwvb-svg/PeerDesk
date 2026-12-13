"""首图交网与实际显示必须能各自缺失。"""
import unittest

from first_transfer import transfer


def frame(i, status, last):
    return dict(frame_id=str(i), verdict=status, last_send_us=last,
                queue_dropped="0", link_lost="0")


def packet(i, size):
    return dict(frame=str(i), wire_bytes=str(size), seq="1")


class TransferTest(unittest.TestCase):
    def test_withdrawn_packet_still_costs_bytes_when_no_picture_is_shown(self):
        frames = [frame(1, "superseded", "20"), frame(2, "NA", "100")]
        row = transfer(frames, [packet(1, 1000), packet(2, 900)], [])
        self.assertEqual((row["target"], row["wire_bytes"]), (2, 1900))
        self.assertEqual(row["assembled_us"], "NA")

    def test_no_display_does_not_move_target_to_a_later_frame(self):
        frames = [frame(1, "ack", "100"), frame(2, "ack", "200")]
        packets = [packet(1, 1000), packet(2, 900)]
        log = [dict(event="receive", detail="assembled=0", at_us="90"),
               dict(event="receive", detail="assembled=1 decoded=0", at_us="120")]
        row = transfer(frames, packets, log)
        self.assertEqual((row["wire_bytes"], row["assembled_us"]), (1000, 120))
        self.assertEqual(row["send_sha256"], transfer(frames, packets[:1], log)["send_sha256"])

    def test_missing_replacement_is_explicit(self):
        row = transfer([frame(1, "superseded", "20")], [packet(1, 1000)], [])
        self.assertEqual((row["target"], row["wire_bytes"]), ("NA", 1000))
        self.assertEqual(transfer([], [], [])["last_send_us"], "NA")

    def test_duplicate_or_reversing_publication_rejected(self):
        with self.assertRaises(ValueError):
            transfer([frame(2, "superseded", "20"), frame(2, "ack", "90")], [], [])
