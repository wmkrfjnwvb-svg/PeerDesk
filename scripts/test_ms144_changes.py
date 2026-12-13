"""逐项记录旧退步转好和新退步，保留两个独立门槛。"""
import runpy
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).parent
compare = runpy.run_path(str(SCRIPTS / "paired-compare.py"))


def fixture(**changes):
    row = dict.fromkeys(compare["LOWER"] + compare["HIGHER"] + compare["IDENTITY"], "1")
    row.update(error="", sharp_ms="0;200;200", world_hash="key", name="test case")
    row.update(changes)
    return {"key": row}


class ChangeTests(unittest.TestCase):
    def changed(self, v1, trial):
        module = runpy.run_path(str(SCRIPTS / "ms144_changes.py"))
        return list(module["changes"](fixture(), v1, trial))

    def test_same_total_different_period_does_not_clear_both(self):
        result, = self.changed(fixture(sharp_ms="0;-;200"), fixture(sharp_ms="0;200;201"))
        self.assertEqual(result["restored"], "sharp_ms[1]")
        self.assertEqual(result["introduced"], "sharp_ms[2]")
        self.assertEqual(result["v1"], "sharp_ms[2]")
        self.assertEqual(result["remaining"], "")

    def test_frozen_tie_can_still_lose_to_v1(self):
        result, = self.changed(fixture(frames="2"), fixture())
        self.assertEqual(result["v1"], "frames")
        self.assertFalse(result["introduced"])

    def test_partial_improvement_does_not_clear_history(self):
        result, = self.changed(fixture(freezes="4"), fixture(freezes="2"))
        self.assertEqual(result["remaining"], "freezes")
        self.assertFalse(result["restored"])
        self.assertFalse(result["v1"])

    def test_strict_identity_and_full_input_still_required(self):
        for trial in ({}, fixture(seed="2"), fixture(sharp_ms="0;300"), fixture(frames="inf")):
            with self.subTest(trial=trial), self.assertRaises(ValueError):
                self.changed(fixture(), trial)

    def test_repair_of_one_row_and_new_loss_in_another_cannot_cancel(self):
        good, = self.changed(fixture(frames="0"), fixture())
        mixed, = self.changed(fixture(frames="0"), fixture(freezes="2"))
        lost, = self.changed(fixture(frames="2"), fixture())
        module = runpy.run_path(str(SCRIPTS / "ms144_changes.py"))
        result = module["summary"]("test", [good, mixed, lost])
        self.assertEqual(result["restored"], 2)
        self.assertEqual(result["v1"], 2)
        self.assertEqual(result["frozen"], 1)
        self.assertEqual(result["clear"], 1)
        self.assertEqual(result["recovered_worlds"], 1)

    def test_format_change_cannot_hide_a_duplicate_or_rename_a_metric(self):
        module = runpy.run_path(str(SCRIPTS / "ms144_changes.py"))
        strict = module["COMPARE"]
        for lines in (["changed format"], ["test case seed=1 stalls 0 → 1"] * 2):
            strict["regressions"] = lambda *_: lines
            with self.assertRaises(ValueError):
                module["losses"]("key", fixture()["key"], fixture()["key"])
