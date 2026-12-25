"""The wait for a successful capture includes lost and superseded frames."""
import unittest

from a3_stages import split


class CaptureWait(unittest.TestCase):
    wait = dict(start_us="500", capture_us="220500", stop_us="300500",
                frame_id="3", wait_us="300000")

    @staticmethod
    def frame(n, captured, shown="NA"):
        return dict(frame_id=str(n), captured_us=str(captured), shown_us=shown,
                    first_send_us=str(captured+500), retry_bytes="0")

    def test_first_attempt_is_not_the_first_success(self):
        frames = {"1": self.frame(1, 499), "2": self.frame(2, 500),
                  "3": self.frame(3, 220500, "300500")}
        entry = split(self.wait, frames, [])
        self.assertEqual(entry["earlier_unshown"], 1)
        self.assertEqual([entry[k] for k in ["first_capture_wait", "next_capture_wait",
                         "capture_to_first_send", "first_send_to_show"]], [0, 220000, 500, 79500])
        frames["2"]["shown_us"] = "31000"
        with self.assertRaises(ValueError):
            split(self.wait, frames, [])

    def test_key_wait_and_boundary(self):
        checks = [dict(at_us="500", decision="key_pending"), dict(at_us="220500", decision="start")]
        entry = split(self.wait, {"3": self.frame(3, 220500, "300500")}, checks)
        self.assertEqual((entry["key_pending_checks"], entry["first_capture_wait"]), (1, 220000))
        self.assertEqual(split(dict(self.wait, frame_id="", capture_us=""), {}, []),
                         {"kind": "boundary"})
