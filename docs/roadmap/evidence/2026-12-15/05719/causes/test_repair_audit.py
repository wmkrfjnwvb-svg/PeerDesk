"""最小反例。禁止读取将来才到的报告，禁止第二次补发沿用原片缺口。"""

import unittest
from pathlib import Path
from unittest.mock import patch

from repair_audit import audit, evidence, reports


def message(now, observed):
    return {
        "generated_us": str(now - 25),
        "processed_us": str(now),
        "arrivals": observed,
        "scheduled": "1:0",
    }


class RepairAudit(unittest.TestCase):
    def test_future_report_is_not_visible(self):
        self.assertEqual(evidence((101, "75"), 100, 10, "11"), "ahead")
        self.assertEqual(evidence((101, "75"), 101, 11, "11"), "received")
        self.assertEqual(evidence(None, 102, 12, "11"), "unreported")

    def test_later_request_refers_to_last_attempt(self):
        files = {
            "pacing.csv": [
                {"frame": "1", "fragment": "0", "kind": kind, "seq": seq, "at_us": at}
                for kind, seq, at in [
                    ("original", "10", "0"),
                    ("rtx", "11", "100"),
                    ("rtx", "12", "205"),
                ]
            ],
            "arrivals.csv": [{"seq": "11", "arrived_us": "180"}],
            "feedback.csv": [message(100, "10:NA"), message(200, "")],
        }
        with patch("repair_audit.read", side_effect=lambda path: files[path.name]):
            result = audit(Path("."))
        self.assertEqual(
            result,
            {("original", "gap", "lost"): 1, ("rtx", "ahead", "in_reverse_transit"): 1},
        )

    def test_ambiguous_timing_or_duplicate_observations_need_full_trace(self):
        with self.assertRaisesRegex(ValueError, "同微秒"):
            reports([message(100, "10:NA"), message(100, "11:75")])
        with self.assertRaisesRegex(ValueError, "重复报文"):
            reports([message(100, "10:NA"), message(110, "10:75")])


if __name__ == "__main__":
    unittest.main()
