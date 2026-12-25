"""Guard a per-world comparison against missing data or an unrelated baseline."""
import unittest
from pathlib import Path

import gate60


class Gate(unittest.TestCase):
    key = ("office", "example")
    ref = dict(input="x", world_hash="w", temporal="1", binary="old", frames_sha="f",
               phases_sha="p", freezes="3", max_gap_us="240000", shown_p10_db="43.1",
               shown_p50_db="48")

    def sample(self, **changes):
        row = dict(self.ref, before_binary="old", before_frames="f", before_phases="p",
                   binary="new", frames_sha="new_frames", same_output="0", issues="", capture_lower="0",
                   capture_p95_us="60000", p95_us="60000", changes="11", pending="0", w18_pass="")
        row.update(changes)
        result, = gate60.check({self.key: self.ref}, {self.key: row})
        return result

    def test_floor_does_not_override_stronger_baseline(self):
        row = self.sample(shown_p10_db="43", p95_us="60001", max_gap_us="240001")
        self.assertEqual((row["quality_down"], row["p10_lt43"]), (1, 0))
        self.assertEqual((row["changes_gt60"], row["capture_gt60"]), (1, 0))
        self.assertEqual((row["longer_gap"], row["more_freezes"]), (1, 0))
        self.assertEqual(self.sample(capture_lower="1")["quality_down"], 1)

    def test_partial_and_static_remain_distinct(self):
        row = self.sample(shown_p10_db="", capture_p95_us="", p95_us="", pending="11")
        self.assertEqual((row["no_picture"], row["changes_missing"], row["no_change_response"]),
                         (1, 1, 1))
        idle = self.sample(changes="0", p95_us="")
        self.assertEqual((idle["changes_measured"], idle["no_change_response"]), (0, 0))
        with self.assertRaises(ValueError):
            self.sample(before_frames="wrong")
        with self.assertRaises(ValueError):
            self.sample(same_output="1")
        with self.assertRaises(ValueError):
            self.sample(shown_p10_db="NaN")

    def test_archived_baseline_includes_separately_licensed_world(self):
        rows = gate60.load(Path(__file__).parent / "evidence/t10-paired.csv.gz")
        self.assertEqual(len(rows), 5527)
        self.assertIn(("by-sa", "b464639f2003a6ee"), rows)
