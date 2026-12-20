"""Fast tests of the offline metric definitions. No batch runs."""
import importlib.util
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest


def local(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


r = local("readout")


class MetricsTest(unittest.TestCase):
    def test_refresh_coalesces_then_deduplicates_refinements(self):
        shown = [(100, 0, 1, 37), (500, 300, 2, 38), (20_000, 400, 3, 40)]
        self.assertEqual(r.present([0, 300], shown, 0), {300: (16667, 38)})

    def test_absent_state_can_be_covered_after_end(self):
        view = {0: (5, 34), 500: (505, 40)}
        self.assertEqual(r.response([0, 200, 500, 615], view, 100, 450), ([.305], 0))
        self.assertEqual(r.response([0, 200, 500, 615], view, 100, 800), ([.305, .005], 1))
        self.assertEqual(r.visible(view, 100, 450), {})

    def test_no_new_states_does_not_score_perfect_latency(self):
        row = r.metrics([0], [{}] * 16, 0, 2_000_000)
        self.assertEqual((row["missing"], row["new_fps"], row["worst_gap_ms"]), (1, 0, 2000))
        self.assertIsNone(row["response_p95_ms"])
        self.assertIsNone(row["gap_p95_ms"])

    def test_quality_compares_common_only_and_reports_coverage(self):
        delta = r.pairing({0: (7, 43), 10: (20, 41)}, {0: (10, 39), 12: (20, 45)}, 0, 30)
        self.assertEqual([delta[k] for k in ("common", "only_v1", "only_current",
                                             "delta_db_p50", "delta_below_minus3")], [1, 1, 1, -4, 1])

    def test_original_dispatch_excludes_repairs(self):
        with TemporaryDirectory() as d:
            folder = Path(d)
            (folder / "pacing.csv").write_text(
                "at_us,kind,frame,wire_bytes,batch\n100,original,7,900,2\n"
                "100,original,7,500,2\n200,original,7,40,3\n300,retry,7,900,4\n")
            entry = dict(frame_id="7", captured_us="30", encoded_us="50", payload_bytes="1300",
                         shown_us="400", luma_psnr_db="41")
            cost = r.change_cost(folder, [entry], 20, 2000)
            self.assertEqual([cost[k] for k in ("first_batch_B", "original_B", "dispatch_ms")],
                             [1400, 1440, .1])

    def test_inputs_and_modes(self):
        with TemporaryDirectory() as d:
            base = Path(d) / "inputs"
            local("controls").generate(base)
            self.assertEqual(len(list(base.glob("*.world"))), 24)
            self.assertIn("rate_bps=-", (base / "office-30-instant.world").read_text())
            self.assertIn("decode_time fixed/45000", (base / "office-60-slow-decode.world").read_text())


if __name__ == "__main__":
    unittest.main()
