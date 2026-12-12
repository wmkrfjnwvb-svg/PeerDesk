"""Only test analytical fixtures. Real measurements are supplied by the caller."""
from pathlib import Path
import runpy
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("mmsys_startup_loss.py")


class StartupLoss(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tool = runpy.run_path(str(SCRIPT))

    def test_distinct_pacing_policies_share_only_the_measured_cabac_payload(self):
        budget = self.tool["B"]
        for arm in ("wire24", "paced24", "cold24", "stall24"):
            self.assertEqual(budget.IDR_BYTES[arm], 214605)
            row = dict(budget.FIXED, name="id", world_hash="h", first_flight=arm, frames_shown="1",
                       first_picture_ms="1", first_shown_psnr="38", sharp_ms="1", blurry_ms="0", session_bad="0")
            self.assertEqual(budget.measurement(row, arm, "h", 3000), (True, False))
            with self.assertRaises(ValueError):
                budget.measurement(row, "cabac24", "h", 3000)

    def test_wire_cost_and_603k_deadline(self):
        data, rs = self.tool["packet_bytes"](214605)
        self.assertEqual((data, rs), (220531, 33600))
        layers = self.tool["layers"]([(0, 603000, 0)], data, rs, [(0, 875000)])
        self.assertEqual(layers["median_bytes"], 208035)
        self.assertEqual(layers["seed_bytes"], 210850)
        self.assertEqual(layers["data_margin_bytes"], -9681)
        self.assertEqual(layers["ideal_data_picture_us"], 3128435)
        self.assertEqual(layers["reserve_rtt_bytes"], 197282)

    def test_missing_log_does_not_invent_a_pace(self):
        row = self.tool["layers"]([(0, 8000, 0)], 220531, 33600)
        self.assertEqual(row["ideal_data_picture_us"], "NA")
        self.assertEqual(row["paced_expected_bytes"], "NA")
        self.assertEqual(row["first_increase_ms"], "NA")

    def test_loss_applies_to_sender_before_bottleneck(self):
        # Send 2x service, lose half before service, then lose all for one ms.
        links = [(0, 8000, 500), (2, 8000, 1000), (3, 16000, 0)]
        pace = [(0, 16000), (4, 8000)]
        self.assertEqual(self.tool["paced"](links, pace, 500, 5500), (6, 5))
        self.assertEqual(self.tool["paced"](links, pace, 2500, 3000), (0, 0))

    def test_report_clock_and_broken_chain(self):
        start = "w [   310 ms] 首图探测：254131 B，起步 875000 bps\n"
        change = "w [   436 ms] 首图探测：875000 → 573551 bps\n"
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.log"
            path.write_text(start + change)
            read = self.tool["read_events"]
            self.assertEqual(read(path, {"w"}, 254131), {"w": [(0, 875000), (436, 573551)]})
            for bad in ["", change, start * 2, start + change * 2, start.replace("254131", "220531"),
                        start.replace("w ", "unknown "), start + change.replace("436", "300")]:
                path.write_text(bad)
                with self.assertRaises(ValueError):
                    read(path, {"w"}, 254131)

    def test_stale_or_mixed_budget_is_rejected(self):
        row = dict(case="a", first_flight="guard24", service_bytes=42)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "budget.csv"
            header = "case,first_flight,service_bytes\n"
            check = self.tool["check_budget"]
            path.write_text(header + "a,guard24,42\n")
            check(path, [row])
            for bad in ["", "a,other,42\n", "a,guard24,43\n", "a,guard24,42\n" * 2,
                        "a,guard24,42\nb,guard24,42\n"]:
                path.write_text(header + bad)
                with self.assertRaises(ValueError):
                    check(path, [row])


if __name__ == "__main__":
    unittest.main()
