"""Only a positive settlement bit establishes delivery of the prior key."""
import unittest

from a3_receipts import confirms, join


class KeyReceipt(unittest.TestCase):
    def test_floor_and_old_bitmap_are_not_proof(self):
        row = dict(floor="50", delivered="2147483650")
        self.assertFalse(confirms(row, 51))
        self.assertFalse(confirms(row, 50))
        self.assertTrue(confirms(row, 49))
        self.assertTrue(confirms(row, 19))
        self.assertFalse(confirms(row, 18))
        self.assertTrue(confirms(dict(floor="0", delivered="2"), 2**32-1))

    def test_timeout_can_precede_late_receipt(self):
        item = dict(start_us="10", first_published_id="3", checks="2", key_pending_checks="2",
                    first_capture_wait="240000", phase="1", world_hash="example")
        frames = {2: dict(key="true", captured_us="0", shown_us="5", settled_us="235000",
                          verdict="timeout", retry_bytes="0"), 3:dict(captured_us="240010")}
        ack = dict(floor="2", delivered="1", generated_us="8", processed_us="250000")
        result = join(item, frames, [ack])
        self.assertEqual((result["verdict"], result["release_to_capture_us"]), ("timeout", 5010))
        self.assertEqual(join(item, frames, [])["processed_us"], "")
        frames[2]["verdict"] = "ack"
        with self.assertRaises(ValueError):
            join(item, frames, [ack])
        ack["processed_us"] = "235000"
        self.assertEqual(join(item, frames, [ack])["processed_us"], "235000")
