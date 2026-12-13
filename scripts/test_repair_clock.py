import unittest
from repair_clock import candidate


class Eligibility(unittest.TestCase):
    def setUp(self):
        self.example = dict(frame=136, data=2, progress={137: 1, 136: 1},
                            requests=1, age=56897, current=61494, previous=51000)

    def test_one_request_with_a_later_frame_and_one_symbol_to_go(self):
        self.assertTrue(candidate(**self.example))

    def test_an_unsupported_or_immature_request_is_unchanged(self):
        for delta in [dict(requests=2), dict(progress={136: 1}), dict(progress={136: 1, 137: 0}),
                      dict(data=1), dict(data=3), dict(previous=None), dict(age=50999),
                      dict(age=61494), dict(progress={136: 0, 137: 1}, data=1)]:
            with self.subTest(delta=delta):
                self.assertFalse(candidate(**dict(self.example, **delta)))
