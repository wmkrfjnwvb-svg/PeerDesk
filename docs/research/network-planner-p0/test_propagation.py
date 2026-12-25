"""Propagation is distinct from an observed RTT and from a source latency."""
import unittest
from propagation import band, bounds


class Propagation(unittest.TestCase):
    @staticmethod
    def segments():
        return "\n".join(["seg_routes 0", "seg_steps 0"] + [
            f"seg.{s}.{direction} delay=fixed:{us} jitter_us=2"
            for s in ["public", "a-lan", "b-lan", "a-egress", "b-egress"]
            for direction, us in [("fwd", 3000), ("rev", 4000)]])

    def test_five_segments_asymmetric(self):
        world = self.segments()
        self.assertEqual(bounds(world), (15000, 20000))
        self.assertEqual(band(bounds(world)), "35_to_45")
        for old, new in [("seg_routes 0", "seg_routes 1"), ("seg_steps 0", "seg_steps 1"),
                         ("a-lan.rev", "b-lan.rev"), ("fixed:3000", "steps:3000")]:
            self.assertIsNone(bounds(world.replace(old, new, 1)))

    def test_both_directions_use_a_conservative_minimum(self):
        world = "links 2\nlink.0 at=0 delay_us=90000 up=1\nlink.1 at=4 delay_us=17000 up=0\n"
        self.assertEqual(bounds(world), (17000, 17000))
        self.assertIsNone(bounds(world.replace("links 2", "links 3")))
        self.assertIsNone(bounds(world.replace("at=0", "at=1")))
        self.assertEqual(band(None), "unclassified")
        self.assertEqual(band((30000, 30000)), "over45_to_60")
        self.assertEqual(band((30000, 30001)), "gt60")
