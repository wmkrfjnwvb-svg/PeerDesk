"""用已完成和已失败的试验检查扩大验证条件。"""
import unittest
from pathlib import Path

from gate import review
from score import control, load

HERE = Path(__file__).resolve().parent


class Gate(unittest.TestCase):
    def test_stop_on_no_gain_or_any_regression(self):
        for arm in ("ledger", "reserve", "share", "delayed"):
            with self.subTest(arm=arm), self.assertRaises(ValueError):
                review(load(HERE / f"{arm}-gate.csv"))

    def test_single_first_then_exact_same_line(self):
        accepted = load(HERE / "separate-gate.csv")
        item = load(HERE / "delayed.csv")
        self.assertEqual(review(item).stage, "line")
        self.assertEqual(review(accepted).stage, "suite")
        other = next(key for key in control if key not in accepted)
        partial = {**item, other: control[other]}
        with self.assertRaises(ValueError):
            review(partial)
        with self.assertRaises(ValueError):
            review({other: control[other]})

    def test_full_set_is_required(self):
        accepted = load(HERE / "separate-gate.csv")
        all_worlds = {**control, **accepted}
        result = review(all_worlds)
        self.assertEqual((result.stage, result.gains), ("complete", 2))
        all_worlds.pop(next(key for key in control if key not in accepted))
        self.assertEqual(review(all_worlds).stage, "suite")


if __name__ == "__main__":
    unittest.main()
