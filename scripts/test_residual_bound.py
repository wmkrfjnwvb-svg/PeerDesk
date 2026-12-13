import unittest

from residual_bound import project


def data(change=2, dot=1, large=1, small=1.5):
    return dict(frame_id=2, pixels=24, error_sq=2, change_sq=change,
                error_dot_change=dot, gain_sq_16=large, gain_sq_4=small)


class ResidualBound(unittest.TestCase):
    def test_exact_oracle_is_not_defined_by_the_sign_of_the_error(self):
        a, b = project(data()), project(data(dot=-1))
        self.assertEqual(a, b)
        self.assertLess(a["whole"], a["block16"])
        self.assertAlmostEqual(a["block4"] - a["before"], 6.02059991328)

    def test_no_change_does_not_explain_the_residual(self):
        result = project(data(0, 0, 0, 0))
        self.assertEqual(result["before"], result["whole"])
        self.assertEqual(result["before"], result["block4"])

    def test_bad_projection_never_produces_a_success(self):
        for broken in [data(dot=3), data(large=0), data(small=2.1),
                       data(0, 0, 1, 2), data(large="nan"), data(dot="inf")]:
            with self.subTest(broken), self.assertRaises(ValueError):
                project(broken)
