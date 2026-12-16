"""用归档反例检验历史退步统计，无需重新回放。"""
import unittest

from progress import HERE, compare, control, frozen, load


class Historical(unittest.TestCase):
    def test_horizontal_snapshot_keeps_all_original_regressions(self):
        report = compare(control)
        self.assertEqual((report.worlds, len(report.before), len(report.after)), (144, 774, 774))
        self.assertEqual((report.losses, report.gains), (set(), set()))
        self.assertEqual(len({k for k, _ in report.after}), 108)

    def test_isolated_success_does_not_cancel_a_different_regression(self):
        report = compare(load(HERE / "pay.csv"))
        self.assertEqual((report.worlds, len(report.gains), len(report.before)), (1, 6, 6))
        self.assertEqual(report.before, report.after)
        self.assertEqual({f for _, f in report.closer}, {"net_queue_dropped"})

    def test_different_items_never_cancel_each_other(self):
        case = load(HERE / "pay.csv")
        key = next(iter(case))
        case[key]["max_wait_ms"] = frozen[key]["max_wait_ms"]
        case[key]["freezes"] = str(int(frozen[key]["freezes"]) + 1)
        report = compare(case)
        self.assertEqual(report.removed, {(key, "max_wait_ms")})
        self.assertEqual(report.added, {(key, "freezes")})

    def test_unknown_and_missing_worlds_are_rejected(self):
        for invalid in ({}, {"other": next(iter(control.values()))}):
            with self.assertRaises(ValueError):
                compare(invalid)


if __name__ == "__main__":
    unittest.main()
