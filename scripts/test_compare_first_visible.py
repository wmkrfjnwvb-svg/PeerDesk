"""CLI tests with frozen ms144 inputs and synthetic evidence, no simulator required."""
import csv
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("compare_first_visible.py")
FROZEN = SCRIPT.resolve().parents[1] / "crates/e2e/bench/ms144/worlds"
A = dict(world_hash="0c08ea6101346153", name="ms-02651", seed=3, codec="h264",
         width=1280, height=720, frame_id=1, captured_us=0, displayed_us=500000,
         last_change_us=0, capture_psnr=38, current_psnr=38, session_bad=0,
         first_flight="arrival-rows")
B = dict(A, world_hash="0c59f54295a50112", name="ms-09401", seed=4)


def prefix(row):
    result = dict(row, prefix_bad=row["session_bad"], until_us=row["displayed_us"])
    del result["session_bad"]
    return result


class Compare(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for row in (A, B):
            name = row["world_hash"] + ".world"
            (self.root / name).write_bytes((FROZEN / name).read_bytes())

    def check(self, code, before=(A, B), after=None, *options, arms=("arrival-rows", "short-rows"),
              worlds=None):
        if after is None:
            after = [dict(r, first_flight=arms[1]) for r in (B, A)]
        paths = self.root / "a.csv", self.root / "b.csv"
        for path, rows in zip(paths, (before, after)):
            with path.open("w", encoding="utf-8", newline="") as f:
                if isinstance(rows, str):
                    f.write(rows)
                elif rows:
                    writer = csv.DictWriter(f, rows[0])
                    writer.writeheader()
                    writer.writerows(rows)
        run = subprocess.run([sys.executable, "-IB", SCRIPT, *paths, "--worlds", worlds or self.root,
                              "--before-arm", arms[0], "--after-arm", arms[1], *options],
                             text=True, capture_output=True)
        self.assertEqual(run.returncode, code, run.stderr)
        self.assertNotIn("Traceback", run.stderr)
        if code == 2:
            self.assertFalse(run.stdout)
            self.assertIn("invalid evidence", run.stderr)
            return
        rows = list(csv.DictReader(io.StringIO(run.stdout)))
        self.assertIn(f"n={len(rows)}", run.stderr)
        self.assertEqual([r["world_hash"] for r in rows], sorted(r["world_hash"] for r in before))
        return rows

    def test_distinguish_calibrated_train_lengths(self):
        before = [dict(r, first_flight="calibrated-rows") for r in (A, B)]
        after = [dict(r, first_flight="calibrated-wide") for r in (B, A)]
        self.check(0, before, after, arms=("calibrated-rows", "calibrated-wide"))
        self.check(2, before, after, arms=("calibrated-wide", "calibrated-rows"))

    def test_full_ms144_with_repeated_names_and_distinct_seeds(self):
        with (FROZEN.parent / "baseline.csv").open(encoding="utf-8", newline="") as f:
            before = [dict(A, world_hash=r["world_hash"], name=r["name"], seed=r["seed"])
                      for r in csv.DictReader(f)]
        after = [dict(r, first_flight="short-rows") for r in reversed(before)]
        self.assertEqual(len(self.check(0, before, after, worlds=FROZEN)), 144)
        self.check(2, before[:-1], after[1:], worlds=FROZEN)

    def test_pair_in_any_order_and_check_exact_boundaries(self):
        rows = self.check(0)
        self.assertEqual(rows[0]["after_clear_500ms"], "1")
        self.assertEqual(rows[1]["after_first_flight"], "short-rows")
        late = dict(A, displayed_us=1000000)
        row = self.check(0, [late, B])[0]
        self.assertEqual(row["before_clear_500ms"], "0")
        self.assertEqual(row["before_clear_1s"], "1")
        self.assertEqual(row["scope"], "first-visible")

    def test_each_metric_and_world_independent_even_above_threshold(self):
        old = dict(A, capture_psnr="39", current_psnr="39")
        new = dict(old, displayed_us=499999, capture_psnr="38.999999999999999999",
                   current_psnr="38.999999999999999999", first_flight="short-rows")
        other = dict(B, displayed_us=500001, first_flight="short-rows")
        a, b = self.check(1, [old, B], [new, other])
        self.assertEqual(a["worse_capture_psnr"], "1")
        self.assertEqual(a["worse_current_psnr"], "1")
        self.assertEqual(b["worse_displayed_us"], "1")
        self.assertEqual([a["failed"], b["failed"]], ["1", "1"])

    def test_absolute_gate_even_without_regression(self):
        for change in (dict(displayed_us=1000001),
                       dict(capture_psnr="37.999999999999999999", current_psnr="37.999999999999999999")):
            old = dict(A, **change)
            new = [dict(r, first_flight="short-rows") for r in (old, B)]
            self.assertEqual(self.check(1, [old, B], new)[0]["after_clear_1s"], "0")

    def test_stale_frame_and_deadline_are_independent_of_capture_quality(self):
        old = dict(A, displayed_us=1934593, last_change_us=1866648, capture_psnr=39)
        for current in ("35.91919454149569", "36", "39"):
            new = dict(old, current_psnr=current, first_flight="short-rows")
            row = self.check(1, [old, B], [new, dict(B, first_flight="short-rows")])[0]
            self.assertEqual(row["after_stale"], "1")
            self.assertEqual(row["after_below_36"], str(int(current.startswith("35"))))
            self.assertEqual(row["worse_current_psnr"], str(int(current != "39")))
            self.assertEqual(row["worse_capture_psnr"], "0")
        self.assertEqual(self.check(0, [dict(A, displayed_us=3000001, last_change_us=2966637), B])
                         [0]["before_timeout_3s"], "1")

    def test_prefix_is_only_a_diagnostic_and_requires_its_own_schema(self):
        old = [prefix(r) for r in (A, B)]
        new = [dict(r, first_flight="short-rows") for r in old]
        self.assertEqual(self.check(3, old, new, "--prefix")[0]["scope"], "prefix-only")
        self.check(2, old, new)
        self.check(2, old, None, "--prefix")
        self.check(2, [A, B], new)
        for change in (dict(prefix_bad=1), dict(until_us=500001), dict(session_bad=0),
                       dict(first_flight="verified"), dict(first_flight="fluid-arrival-rows")):
            arm = change.get("first_flight", "arrival-rows")
            self.check(2, [dict(r, **change) for r in old], new, "--prefix", arms=(arm, "short-rows"))

    def test_labels_must_match_exporter_and_network_model(self):
        for arm in ("typo", "", "fluid-verified", "fluid-arrival-rows"):
            self.check(2, [dict(r, first_flight=arm) for r in (A, B)], arms=(arm, "short-rows"))
        plain = [{k: v for k, v in row.items() if k != "first_flight"} for row in (A, B)]
        self.check(2, plain)
        self.check(0, plain, arms=("unlabelled", "short-rows"))
        self.check(2, [dict(r, first_flight="unlabelled") for r in (A, B)],
                   arms=("unlabelled", "short-rows"))

    def test_bad_rows_never_produce_partial_output(self):
        for change in (dict(session_bad=1), dict(session_bad="NA"), dict(captured_us=1),
                       dict(last_change_us=33333), dict(last_change_us=500001), dict(frame_id=0),
                       dict(frame_id=2), dict(frame_id=2**32), dict(displayed_us=0),
                       dict(displayed_us=33000000), dict(displayed_us=2**64), dict(captured_us=533328),
                       dict(current_psnr=39), dict(capture_psnr=0), dict(current_psnr="inf"),
                       dict(capture_psnr="NaN"), dict(current_psnr="NA"), dict(current_psnr="1e2"),
                       dict(capture_psnr=100, current_psnr=100), dict(capture_psnr=-1),
                       dict(first_flight="verified"), dict(world_hash=A["world_hash"]),
                       dict(name="wrong"), dict(width=0), dict(height=721), dict(seed=5),
                       dict(codec="fake"), dict(world_hash="0000000000000000")):
            with self.subTest(change=change):
                self.check(2, [A, dict(B, **change)])

    def test_coverage_and_provenance(self):
        self.check(2, [])
        self.check(2, [A, A])
        self.check(2, [A, B], [dict(A, first_flight="short-rows"), dict(B, session_bad=1, first_flight="short-rows")])
        self.check(2, [A, B], [dict(A, first_flight="short-rows"), dict(B, first_flight="arrival-rows")])
        self.check(2, [A], [dict(A, first_flight="short-rows")])
        self.check(2, [dict(r, prefix_bad=0) for r in (A, B)])
        self.check(2, ",".join(A) + ",seed\n")
        first = self.root / (A["world_hash"] + ".world")
        first.write_bytes(first.read_bytes() + b"# changed\n")
        self.check(2)
        first.rename(self.root / "unknown.world")
        self.check(2)


if __name__ == "__main__":
    unittest.main()
