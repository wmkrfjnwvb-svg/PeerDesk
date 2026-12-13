import unittest

from refine_evidence import events, matched


class RefineEvidence(unittest.TestCase):
    def test_wall_clock_is_not_part_of_the_replay_but_simulation_time_is(self):
        start = "frame_id=4 at_us=30 outcome=encoded final_bytes=22"
        normal = events([start + " first_us=1 retry_us=2 setup_us=0"])
        self.assertEqual(normal, events([start + " first_us=3 retry_us=1 setup_us=8"]))
        self.assertNotEqual(normal, events([start.replace("at_us=30", "at_us=31")]))
        self.assertNotEqual(normal, events([start.replace("final_bytes=22", "final_bytes=23")]))

    def test_duplicates_in_one_event_do_not_overwrite_the_first_value(self):
        with self.assertRaises(ValueError):
            events(["frame_id=1 at_us=2 outcome=wait at_us=3"])

    def test_only_the_first_decision_on_an_identical_prefix_can_verify_cost(self):
        prefix = "frame_id=2 at_us=40 outcome=wait"
        old = "frame_id=2 at_us=50 outcome=no_improvement selected=24 step_stop=cap step_limit=20 step_last_bytes=23"
        new = "frame_id=2 at_us=50 outcome=encoded selected=23 step_stop=measured final_bytes=18 key=false"
        attempt = dict(frame_id="2", at_us="50", submitted="1", trial_qp="23",
                       limit="20", estimate="23", actual="18", key="false")
        before = events([prefix, old])
        after = events([prefix, new])
        self.assertEqual(matched(before, after, [attempt]), ["verified"])
        self.assertEqual(matched(before, before, [attempt]), ["unchanged"])
        after[0]["at_us"] = "39"
        self.assertEqual(matched(before, after, [attempt]), ["diverged"])
        for field in ("at_us", "estimate", "limit", "trial_qp"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                matched(before, before, [dict(attempt, **{field: "55"})])
        with self.assertRaises(ValueError):
            matched(before, before, [])
        with self.assertRaises(ValueError):
            matched(before, events([prefix, new]), [dict(attempt, actual="21")])
