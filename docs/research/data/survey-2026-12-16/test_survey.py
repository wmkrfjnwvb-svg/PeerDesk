"""固定历史身份、输入窗口、缺图、分位与离线显示边界。"""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("survey", Path(__file__).with_name("survey.py"))
survey = importlib.util.module_from_spec(spec)


class Survey(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec.loader.exec_module(survey)

    def test_design(self):
        worlds = dict(survey.matrix())
        self.assertEqual(len(worlds), 6 * 4 * 3 + 4 * 7 - 2 + 6)
        self.assertEqual(sum("links 7\n" in w for w in worlds.values()), 36)
        self.assertIn("action=typing", worlds["lan-office-1080p60-s1"])
        self.assertIn("loss_permille=20 ", worlds["wifi-design-1080p60-s3"])
        self.assertIn("rate_bps=45000000 ", worlds["access-video-2160p120-s1"])
        for name, body in worlds.items():
            p = survey.parameters(body)
            self.assertEqual(p["name"], name)
            self.assertLessEqual(p["duration_us"], 6_000_000)
            self.assertGreater(p["duration_us"], 5_990_000)

    def test_rdp(self):
        rows = dict(survey.office_access())
        self.assertEqual(len(rows), 3)
        self.assertIn("rate_bps=5000000 ", rows["rdp-office-1080p30-s1"])

    def test_sources(self):
        rows = list(survey.external())
        self.assertEqual(len(rows), 662)
        self.assertEqual(len(dict(rows)), 662)
        self.assertEqual(len(survey.development()), 3616)
        self.assertIn("b464639f2003a6ee", dict(rows))

    def test_display(self):
        spec = dict(name="demo", width=1280, height=720, duration_us=1_000_000)
        frame = dict(width="1280", height="720", captured_us="10000", shown_us="160000",
                     luma_psnr_db="38.0")
        stats = survey.frame_stats([frame], spec)
        self.assertEqual(stats["native"], 1)
        self.assertEqual(stats["under150ms"], 0)
        self.assertEqual(stats["interval_p95_us"], "NA")
        self.assertEqual(survey.frame_stats([], spec)["first_us"], "NA")
        with self.assertRaises(ValueError):
            survey.frame_stats([dict(frame, captured_us="160001")], spec)

    def test_panel(self):
        self.assertEqual(survey.updates([10, 16666, 16666, 33334, 99999], 60, 100000), 2)
        self.assertEqual(survey.updates([], 60, 100000), 0)

    def test_missing(self):
        self.assertEqual(survey.quantile([], 95), "NA")
        self.assertEqual(survey.quantile([42, 100, 12], 95), 100)
        self.assertEqual(survey.clarity([]), ("NA", "NA", "NA", "NA"))
        self.assertEqual(survey.clarity([(5, 30), (10, 35)]), ("NA", "NA", "NA", "NA"))
        self.assertEqual(survey.clarity([(5, 36), (11, 35), (20, 38)]), (5, 20, 11, 20))
        self.assertEqual(survey.clarity([(5, 38), (10, 32)]), (5, 5, 10, "NA"))


if __name__ == "__main__":
    unittest.main()
