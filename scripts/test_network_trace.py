"""时间线必须拒绝缺失、错序和越级调用。"""

import contextlib
import io
import runpy
import tempfile
import unittest
from pathlib import Path

VIEW = runpy.run_path(str(Path(__file__).with_name("network-trace.py")))
timeline = VIEW["timeline"]
compare = VIEW["compare"]


def sample():
    return [
        line.split()
        for line in (
            "abc 1 5 30 enter 1 0 feedback NA NA 7 begin",
            "abc 2 5 31 enter 2 1 measure 3 NA 7 begin",
            "abc 3 5 32 decision 2 1 rate 3 8 7 bps=99",
            "abc 4 5 33 exit 2 1 measure 3 NA 7 end",
            "abc 5 6 45 exit 1 0 feedback NA NA 7 end",
        )
    ]


class TraceTest(unittest.TestCase):
    def test_same_time_has_a_parent_and_a_strict_order(self):
        log = timeline(sample())
        for _ in range(3):
            row, stack = next(log)
        self.assertEqual([frame[2] for frame in stack], ["feedback", "measure"])
        self.assertEqual(row[8:11], ["3", "8", "7"])
        self.assertEqual(len(list(log)), 2)

    def test_corrupt_and_incomplete_logs_fail(self):
        for field, value in (
            (0, "other"),
            (1, "5"),
            (2, "4"),
            (3, "29"),
            (4, "invalid"),
            (5, "0"),
            (6, "0"),
        ):
            rows = sample()
            rows[2][field] = value
            with self.assertRaises(ValueError):
                list(timeline(rows))
        for rows in ([], sample()[:-1], sample()[1:]):
            with self.assertRaises(ValueError):
                list(timeline(rows))

    def test_comparison_ignores_wall_time_and_reports_the_first_changed_value(self):
        rows = sample()
        rows[-1][3] = "90"
        with contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(compare(timeline(sample()), timeline(rows), True), 0)
            rows[2][-1] = "bps=98"
            self.assertEqual(compare(timeline(sample()), timeline(rows), True), 1)
            self.assertIn("feedback > measure", output.getvalue())
            self.assertIn("bps=98", output.getvalue())

    def test_chain_joins_by_whole_ids_and_includes_nacks(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "pacing.csv").write_text("seq,frame\n0,3\n1,33\n")
            (root / "feedback.csv").write_text(
                "seq,arrivals,nacks,progress,scheduled\n5,0:42,,,\n6,1:54,33:2,,\n7,,3:2,,\n"
            )
            self.assertEqual(VIEW["links"](root, "3"), ({"0"}, {"5", "7"}))


if __name__ == "__main__":
    unittest.main()
