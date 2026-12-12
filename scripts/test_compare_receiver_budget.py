"""Exercise the fixed receiver experiment without compiling or launching a simulator."""
import contextlib
import csv
from decimal import Decimal
from io import StringIO
from itertools import product
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name("compare_receiver_budget.py")
HEADER = ("fps,service_us,delay_us,source_frames,frames,completed,shown,unfinished,"
          "queue_p50_us,queue_p95_us,queue_max_us,latency_p95_ms,max_wait_ms,freezes,"
          "first_ms,psnr_p10,psnr_p50,end_psnr,sent_bytes,reverse_bytes,extra_bytes,"
          "reports,accepted,ignored,rejected,bad,retransmitted,wall_p95_us").split(",")


def matrix():
    for fps, service, delay in product((30, 60, 144, 240, 360), (2000, 4000, 20000), (2000, 90000)):
        values = [fps, service, delay, fps * 2, 49, 42, 41, 3, 125, 3000, 5000,
                  "162.123", "136.666", 1, "111.111", "42.12345", "45.00000", "37.12345",
                  200000, 4000, 1110, 30, 24, 4, 0, 0, 0, 2000]
        yield dict(zip(HEADER, values, strict=True))


class ReceiverGate(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.main = staticmethod(runpy.run_path(str(SCRIPT))["main"])

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.before = Path(tmp.name) / "a.csv"
        self.after = Path(tmp.name) / "b.csv"
        self.write(self.before)
        self.write(self.after)

    def write(self, path, rows=None, fields=HEADER):
        with path.open("w", newline="", encoding="utf-8") as stream:
            writer = csv.writer(stream)
            writer.writerow(fields)
            for row in (matrix() if rows is None else rows):
                writer.writerow(row.values() if isinstance(row, dict) else row)

    def check(self, expected):
        log = StringIO()
        with contextlib.redirect_stdout(log), contextlib.redirect_stderr(log):
            status = self.main([str(self.before), str(self.after)])
        self.assertEqual(status, expected, log.getvalue())
        return log.getvalue()

    def test_public_entry_point_propagates_failure(self):
        rows = list(matrix())
        rows[-1].update(first_ms="111.112")
        self.write(self.after, rows)
        argv = [str(SCRIPT), str(self.before), str(self.after)]
        with patch("sys.argv", argv), contextlib.redirect_stdout(StringIO()), self.assertRaises(SystemExit) as ex:
            runpy.run_path(str(SCRIPT), run_name="__main__")
        self.assertEqual(ex.exception.code, 1)

    def test_pair_by_settings_and_separate_instrumentation(self):
        rows = list(matrix())
        rows[0].update(frames=48, reports=31, accepted=30, ignored=0, wall_p95_us=50000)
        self.write(self.after, reversed(rows))
        log = self.check(0)
        self.assertIn("PASS", log)
        self.assertIn("diagnostic accepted up=1 down=0 same=29 largest=+6@30/2000/2000", log)
        self.assertIn("wall_p95_us", log)

    def test_every_regression_survives_better_results_in_another_cell(self):
        higher = "completed shown psnr_p10 psnr_p50 end_psnr".split()
        lower = ("unfinished queue_p50_us queue_p95_us queue_max_us latency_p95_ms "
                 "max_wait_ms freezes first_ms sent_bytes reverse_bytes extra_bytes retransmitted").split()
        for field in higher + lower:
            with self.subTest(field=field):
                rows = list(matrix())
                old = Decimal(rows[0][field])
                step = Decimal(1).scaleb(old.as_tuple().exponent)
                change = -step if field in higher else step
                rows[0][field] = old + change
                if old > 0:
                    rows[1][field] = old - change
                self.write(self.after, rows)
                log = self.check(1)
                self.assertIn(f"FAIL fps=30 service_us=2000 delay_us=2000 {field}", log)

    def test_bytes_are_separate_upper_bounds(self):
        rows = list(matrix())
        rows[0].update(sent_bytes=180000, reverse_bytes=3900, extra_bytes=1111)
        rows[2].update(shown=40, psnr_p50="44.99999")
        self.write(self.after, rows)
        log = self.check(1)
        self.assertIn("regressions=3", log)
        self.assertIn("failed_cells=2", log)

    def test_equal_or_better_values_pass_without_rounding_away_small_changes(self):
        self.assertIn("regressions=0", self.check(0))
        rows = list(matrix())
        rows[-1].update(shown=42, completed=43, unfinished=2, queue_p50_us=124, queue_p95_us=2999,
                        queue_max_us=4999, latency_p95_ms="162.122", max_wait_ms="136.665",
                        first_ms="111.110", freezes=0, psnr_p10="42.12346", psnr_p50="45.00001",
                        end_psnr="37.12346", sent_bytes=199999, reverse_bytes=3999, extra_bytes=1109)
        self.write(self.after, rows)
        log = self.check(0)
        self.assertIn("largest=-0.001@360/20000/90000", log)
        self.assertIn("largest=+0.00001@360/20000/90000", log)

    def test_no_matching_subset_even_if_both_omit_the_same_cell(self):
        for path in (self.before, self.after):
            self.write(path, list(matrix())[1:])
        self.assertIn("missing", self.check(2))

    def test_duplicate_outside_grid_and_missing_cell(self):
        for changes in ({"fps": 29}, {"delay_us": 500}, {"service_us": 2500}, {"delay_us": 90000}):
            rows = list(matrix())
            rows[0].update(changes)
            self.write(self.after, rows)
            self.check(2)

    def test_column_integrity(self):
        for fields in (HEADER[::-1], HEADER[:-1], HEADER + ["unknown"], HEADER[:-1] + ["frames"]):
            self.write(self.after, fields=fields)
            self.check(2)
        for bad in ([], [1], [1] * (len(HEADER) + 1)):
            self.write(self.after, [*matrix(), bad])
            self.check(2)
        self.after.write_text(",".join(HEADER) + '\n"1', encoding="utf-8")
        self.check(2)
        self.after.write_bytes(b"\xff")
        self.check(2)
        self.after.unlink()
        self.check(2)

    def test_canonical_exported_numbers_only(self):
        for field in HEADER:
            for invalid in ("-1", "NaN", "Infinity", "1e0", "", "0 ", "18446744073709551616"):
                with self.subTest(field=field, invalid=invalid):
                    rows = list(matrix())
                    rows[0][field] = invalid
                    self.write(self.after, rows)
                    self.assertIn(field, self.check(2))

    def test_completions_cannot_exceed_single_decoder_service_budget(self):
        rows = list(matrix())
        rows[-1].update(completed=100, frames=120)
        self.write(self.after, rows)
        self.check(2)

    def test_inconsistent_evidence_on_either_side(self):
        cases = [
            dict(source_frames=61), dict(frames=61), dict(completed=50), dict(shown=0),
            dict(shown=43), dict(unfinished=8), dict(queue_p95_us=5), dict(queue_max_us=2_000_001),
            dict(first_ms="0.000"), dict(latency_p95_ms="2001.000"), dict(max_wait_ms="2001.000"),
            dict(psnr_p10="46.00000"), dict(end_psnr="200.00000"), dict(first_ms="120.0"),
            dict(sent_bytes=0), dict(extra_bytes=4001), dict(extra_bytes=0), dict(extra_bytes=29),
            dict(freezes=42),
            dict(reports=43), dict(accepted=27), dict(rejected=1), dict(bad=1),
            dict(reports=0, extra_bytes=0, accepted=0, ignored=0),
            dict(retransmitted=2**32), dict(freezes=2**32),
            dict(latency_p95_ms="0.100"), dict(ignored=7), dict(accepted=31),
            dict(queue_p95_us=6000), dict(accepted=3, rejected=0, reports=0),
        ]
        for change in cases:
            with self.subTest(change=change):
                rows = list(matrix())
                rows[0].update(change)
                for path in (self.before, self.after):
                    self.write(path, rows)
                    self.check(2)
                    self.write(path)


if __name__ == "__main__":
    unittest.main()
