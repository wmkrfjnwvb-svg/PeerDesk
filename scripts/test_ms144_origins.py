"""离线诊断面对不完整或相同前缀时，不能替场景判定成因。"""

import runpy
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory


def event(kind, time, value):
    return (time, kind, value)


class OriginTests(unittest.TestCase):
    def setUp(self):
        self.identify = runpy.run_path(str(Path(__file__).with_name("ms144_origins.py")))["identify"]

    def test_closed_frame_does_not_replace_a_later_event(self):
        shared = [event("R", 60, 3)]
        v1 = shared + [event("M", 60, 1), event("G", 67, 1)]
        old = shared + [event("G", 67, 0)]
        self.assertEqual(self.identify(old, v1, old, v1, old), (60, "M", "count", True))

    def test_initial_reordering_can_hide_a_second_difference(self):
        header = [event("R", 60, 0)]
        old = [event("R", 60, 1), event("G", 67, 0)]
        v1 = header + [event("M", 60, 1)]
        no_count = header + [event("G", 67, 1)]
        first = [old[0], event("G", 67, 1)]
        self.assertEqual(self.identify(old, v1, no_count, first, old),
                         (60, "R", "arrival", True))

    def test_neither_one_factor_restores_the_first_event(self):
        old = [event("G", 66, 0)]
        v1 = [event("G", 66, 2)]
        partial = [event("G", 66, 1)]
        self.assertEqual(self.identify(old, v1, partial, v1, old),
                         (66, "G", "joint", True))

    def test_an_earlier_difference_disqualifies_a_matching_endpoint(self):
        old = [event("R", 60, 0), event("G", 66, 0)]
        v1 = [old[0], event("G", 66, 2)]
        other = [event("R", 60, 1), old[1]]
        self.assertEqual(self.identify(old, v1, other, v1, other),
                         (66, "G", "unresolved", False))

    def test_equal_prefix_cannot_prove_world_equality(self):
        same = [event("G", 66, 0)]
        self.assertEqual(self.identify(same, same, same, same, same),
                         (None, "", "same", True))


class Boundaries(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.module = runpy.run_path(str(Path(__file__).with_name("ms144_origins.py")))

    def test_missing_stop_and_truncated_rows_are_rejected(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "prefix.log"
            for bad in ("G,0,1,2,3,true,false,true,false", "M,1,0\nT,433329",
                        "G,0,1,2,3,true,false,true,false\nT,0"):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    path.write_text(bad, encoding="utf-8")
                    self.module["read_events"](path)

    def test_task_budget_is_distinct_from_actual_frame_and_send(self):
        old = [(60, "E", "E,2,60,60,33333,1000,800,3,500,false,43,300,false"),
               (70, "S", "S,1,2,70,332,Media")]
        now = [(60, "E", "E,2,60,60,33333,2000,900,4,500,false,43,300,false"),
               (75, "S", "S,1,2,75,332,Media")]
        times = self.module["first_effects"](old, now)
        self.assertEqual(times, {"task_us": 60, "output_us": None, "send_us": 70})

    def test_later_probe_divergence_survives_both_factor_reversals(self):
        shared = "G,0,1,2,3,true,false,true,false\n"
        early = "R,1,1,10,0,5\n"
        changed = "R,0,1,10,0,6\n"
        packet = "S,9,0,20,1200,Probe(1)"
        late = "G,25,1,2,3,true,false,true,false"
        rows = {"old": early + packet, "v1": changed + late, "both": early + late,
                "arrival": early + late, "count": changed + late}
        with TemporaryDirectory() as folder:
            root = Path(folder)
            for arm, body in rows.items():
                (root / arm).mkdir()
                (root / arm / "x.log").write_text(shared + body + "\nT,30\n", encoding="utf-8")
            result = self.module["origin"](root, "x")
            self.assertEqual(result["first_us"], 10)
            self.assertEqual(result["both_first_us"], 20)
            self.assertEqual(result["both_old_event"], packet)
            self.assertEqual(result["both_event"], late)

    def test_an_empty_encode_is_not_a_published_frame(self):
        empty = (10, "E", "E,1,10,10,33333,1000,800,3,500,false,0,0,false")
        key = (20, "E", "E,1,20,20,33333,1000,800,3,500,false,43,300,true")
        times = self.module["first_effects"]([empty, key], [key])
        self.assertEqual(times, {"task_us": 10, "output_us": None, "send_us": None})

    def test_key_split_needs_original_fragments_of_the_same_key_on_both_sides(self):
        key = (60, "E", "E,2,60,60,33333,1000,800,3,500,false,43,300,true")
        left = (70, "S", "S,1,2,70,332,Media")
        probe = (75, "S", "S,2,0,75,1200,Probe(1)")
        right = (90, "S", "S,3,2,90,332,Media")
        split = self.module["first_probe_in_key"]
        self.assertEqual(split([key, left, probe, right]), (75, 20))
        for tail in ("S,3,3,90,332,Media", "S,3,0,90,332,Media", "S,3,2,90,332,Retransmit"):
            self.assertEqual(split([key, left, probe, (90, "S", tail)]), (75, None))
        self.assertEqual(split([left, probe, right]), (75, None))
        self.assertEqual(split([key, left, right]), (None, None))

    def test_handoff_tracks_the_actual_split_key_not_a_fixed_frame_number(self):
        earlier = (10, "E", "E,2,10,10,33333,1000,800,3,500,false,43,300,true")
        key = (60, "E", "E,3,60,60,33333,1000,800,3,1000,false,43,300,true")
        left = (70, "S", "S,1,3,70,332,Media")
        probe = (75, "S", "S,2,0,75,1200,Probe(1)")
        right = (90, "S", "S,3,3,90,332,Media")
        common = [earlier, key, left]
        handoff = self.module["handoff"]
        result = handoff(common + [probe, right], common + [(80, "S", "S,2,3,80,332,Media")])
        self.assertEqual(result["frame"], "3")
        self.assertEqual(result["first_us"], 75)
        self.assertEqual((result["lab_last"], result["trial_last"]), (90, 80))
        self.assertIsNone(result["trial_split_us"])
        self.assertIsNone(handoff(common, common)["frame"])
        self.assertIsNone(handoff(common, common)["first_us"])

    def test_archived_misses_and_new_misses_are_not_offset_by_recoveries(self):
        before = {"sharp_ms": "0;490;499;0;-;" + ";".join(["-"] * 7)}
        current = {"sharp_ms": "-;0;500;-;0;" + ";".join(["-"] * 7)}
        previous = {"sharp_ms": "0;-;501;0;-;" + ";".join(["-"] * 7)}
        cases = self.module["idle_cases"](before, current, previous)
        self.assertEqual(cases, [(1, "recovered"), (2, "missed"), (3, "new")])

    def test_opening_is_excluded_and_500_ms_is_not_a_pass(self):
        old = {"sharp_ms": "0;499;500;0;" + ";".join(["-"] * 8)}
        new = {"sharp_ms": "-;500;-;-;" + ";".join(["-"] * 8)}
        self.assertEqual(self.module["misses"](old, new), [1, 3])


if __name__ == "__main__":
    unittest.main()
