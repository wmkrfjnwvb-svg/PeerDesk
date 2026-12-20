"""Run python3 -B -m unittest discover -s scripts/office30. No encoders or network."""
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare as c  # noqa: E402


class Metrics(unittest.TestCase):
    def test_windows(self):
        self.assertIsNone(c.windows([], 0, c.US-1)["lt25_us"])
        self.assertEqual(c.windows([], 0, c.US)["lt25_us"], 1)
        times = list(range(0, 2*c.US, 40_000))
        times.remove(480_000)
        result = c.windows(times, 0, 2*c.US)
        self.assertEqual(result["longest_lt25_us"], 480_001)
        self.assertEqual(result["lt25_us"], 480_001)
        self.assertEqual(result["max_1s"], 25)
        self.assertEqual(c.windows(list(range(30)), 0, c.US)["eq30_us"], 1)

    def test_gap_and_missing(self):
        result = c.movement([0, 1, 2, 3], {0: (1, 35), 1: (60_001, 35), 3: (c.US, 28)}, 0, c.US)
        self.assertEqual(result["gap_p95_ms"], 60)
        self.assertEqual(result["max_blank_ms"], 939.999)
        self.assertEqual(result["late"], 1)
        self.assertEqual(result["never_shown"], 1)
        self.assertEqual(result["no_advance"], 0)
        self.assertEqual(result["new_fps"], 2)
        blank = c.movement([0], {}, 0, c.US)
        self.assertIsNone(blank["gap_p95_ms"])
        self.assertIsNone(blank["latency_p95_ms"])
        self.assertEqual(blank["max_blank_ms"], 1000)

    def test_reblur_not_hidden_by_final_recovery(self):
        history = [(0, 0, 50), (1, 1, 38), (1000, 1, 34), (3000, 1, 39)]
        self.assertEqual(c.still(history, 1, 500, 4000),
                         dict(end_db=39, first_ms=0, peak_drop_db=4, drop_gt3_ms=2,
                              stable_to_baseline_ms=None))
        self.assertIsNone(c.still(history, 2, 500, 4000)["end_db"])
        self.assertEqual(c.still(history, 1, 500, 4000, 38)["stable_to_baseline_ms"], 2.5)
        self.assertIsNone(c.still(history, 1, 500, 4000, 40)["stable_to_baseline_ms"])
        self.assertEqual(c.still(history, 1, 2000, 4000, 39)["peak_drop_db"], 0)

    def test_refresh_and_exact_target(self):
        trace = c.Trace({}, [0, 10_000, 40_000], [("Switching", 0, 100_000)],
                        {0, 10_000}, [(1, 0, 1, 40), (11_000, 10_000, 2, 33),
                                      (20_000, 10_000, 3, 41)])
        first = c.project(trace, 0, 2, [], 0)
        self.assertEqual(first.first, {10_000: (16_667, 33)})
        self.assertEqual(c.switch(trace, first, 0, 10_000)["status"], "coalesced")
        self.assertEqual(c.switch(trace, first, 40_000, 100_000)["status"], "no_frame")
        self.assertEqual(c.switch(trace, first, None, None)["status"], "unknown")
        second = c.project(trace, 1, 2, [], 0)
        self.assertEqual(second.first[0][0], 8334)
        self.assertEqual(c.switch(trace, second, 0, 10_000)["status"], "visible")
        stalled = c.project(trace, 0, 1, [(0, 50_000)], 1)
        self.assertEqual(stalled.first, {10_000: (50_000, 41)})
        late = c.switch(trace, stalled, 10_000, 40_000)
        self.assertIsNone(late["first_ms"])
        self.assertEqual(late["status"], "expired")
        lagged = c.project(trace, 0, 1, [], 100_000)
        self.assertEqual(c.switch(trace, lagged, 10_000, 40_000)["status"], "outside_horizon")

    def test_gui_blocks_display_tick_even_if_ready_before_pause(self):
        trace = c.Trace({}, [0, 12_000], [("Scrolling", 0, 100_000)],
                        {0, 12_000}, [(9000, 0, 1, 40)])
        pause = [(10_000, 50_000)]
        self.assertEqual(c.project(trace, 0, 1, pause, 0).first, {0: (50_000, 40)})
        trace.shown.append((49_000, 12_000, 2, 37))
        self.assertEqual(c.project(trace, 0, 1, pause, 0).first, {12_000: (50_000, 37)})
        # A distinct lag can push the second completion beyond the recovery tick.
        self.assertEqual(c.project(trace, 0, 1, pause, 2000).history,
                         [(50_000, 0, 40), (66_667, 12_000, 37)])
        self.assertEqual(c.project(trace, 1, 2, pause, 0).history, [(58_334, 12_000, 37)])
        self.assertEqual(c.project(trace, 0, 1, pause+[(45_000, 70_000)], 0).history,
                         [(83_334, 12_000, 37)])

    def test_refresh_matches_existing_unblocked_clock(self):
        from motion import presentations
        events = [(t, t, i, 42) for i, t in enumerate([0, 1, 16_666, 16_667, 17_000, 50_000])]
        for phase in range(16):
            self.assertEqual(list(c.refresh(events, phase, 16, [], 0)),
                             list(presentations(events, 60, phase, 16)))

    def test_all_switch_targets(self):
        good = dict(source_us=0, a_status="visible", a_first_ms=25)
        expired = dict(source_us=1, a_status="expired", a_first_ms=None)
        unknown = dict(source_us=None, a_status="unknown", a_first_ms=None)
        self.assertEqual(c.all_target_p95([good]*18+[expired], "a_"), "+inf")
        self.assertEqual(c.all_target_p95([good]*19+[expired], "a_"), 25)
        self.assertIsNone(c.all_target_p95([unknown], "a_"))

    def test_steady_gate_distinguishes_startup_and_tail(self):
        sources = [i*c.US//30 for i in range(60)]
        first = {s: (((i+2)*c.US+29)//30, 40) for i, s in enumerate(sources)}

        def evaluate():
            result = c.movement(sources, first, 0, 2*c.US)
            row = c.sides([result, result])
            failures = c.check(dict(motion=[row], switches=[]), SimpleNamespace(require_30=True))
            return result, failures

        result, failures = evaluate()
        self.assertLess(result["eq30_us"], result["window_us"])
        self.assertEqual(result["steady_eq30_us"], result["steady_window_us"])
        self.assertEqual(result["startup_ms"], 66.667)
        self.assertEqual(result["tail_status"], "late")
        self.assertEqual(result["tail_latency_ms"], 66.668)
        self.assertEqual(failures, {})
        del first[sources[25]]
        self.assertIn("motion.outside_steady_30", evaluate()[1])

    def test_same_source_delta(self):
        a = c.View({0: (10, 40), 1: (20, 37)}, [], set(), set())
        b = c.View({0: (15, 36), 2: (30, 39)}, [], set(), set())
        self.assertEqual(c.pairing([0, 1, 2, 3], [a, b], 31),
                         dict(common=1, baseline_only=1, candidate_only=1, neither=1,
                              delta_p10_db=-4, delta_p50_db=-4, below_minus3=1))

    def test_thirty_in_burst_is_not_steady(self):
        for offset in (0, 250_000, 500_000):
            sources = [100_000+offset+i*c.US//60 for i in range(30)]
            result = c.movement(sources, {s: (s, 40) for s in sources}, 0, 1_200_000)
            self.assertEqual(result["steady_eq30_us"], 1)
            row = c.sides([result, result])
            failures = c.check(dict(motion=[row], switches=[]), SimpleNamespace(require_30=True))
            self.assertEqual(failures, {"motion.steady_gap_gt_3_refreshes": 1})

    def test_typing_final_state_and_response(self):
        sources = [0, 100_000]
        baseline = c.typing_stats(sources, {0: (1000, 40), 100_000: (101_000, 40)}, 150_000, 200_000)
        for delay in (50_000, 100_000):
            candidate = c.typing_stats(sources, {0: (1000, 40), 100_000: (100_000+delay, 40)},
                                       150_000, 200_000)
            row = dict(sources=2, lost_sources=0, **c.sides([baseline, candidate]))
            failures = c.check(dict(motion=[], switches=[], typing=[row]),
                               SimpleNamespace(require_30=False))
            self.assertIn("typing.response_p95_ms", failures)
            self.assertIn("typing.in_phase", failures)
            self.assertEqual("typing.final_missing" in failures, delay == 100_000)


class Archive(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.args = []
        for side in c.SIDES:
            d = self.root / side / "abcd"
            d.mkdir(parents=True)
            self.args.extend(["--"+side, str(d.parent)])
            data = {
                "result.csv": "world_hash,session,name,codec,byte_model,sim_s,frames,seed,"
                              "byte_noise,rng_layout,source_hash,error\n"
                              "abcd,office,example,h264,default,2.000,4,5,default,1,abcd,\n",
                "opportunities.csv": "at_us,source_changed\n0,true\n50000,true\n"
                                     + ("55000,false\n" if side == "candidate" else "")
                                     + "1000000,true\n",
                "frames.csv": "frame_id,captured_us,shown_us,luma_psnr_db\n1,0,0,40\n"
                              "2,50000,50000,36\n3,1000000,1001000,31\n4,1200000,1200000,40\n",
                "freshness.csv": "phase,end_us,current_source,captured_us,captured_source\n"
                                 "1,1000000,2,50000,2\n2,1100000,3,1000000,3\n3,2000000,3,1200000,3\n",
                "phases.txt": "0 Scrolling\n1000 Switching\n1100 Idle\n",
            }
            for name, text in data.items():
                (d / name).write_text(text, encoding="utf-8")
        self.out = self.root / "out"
        self.args.extend(["--out", str(self.out), "--display-phases", "2"])

    def run_tool(self, *opts):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            return c.main(self.args + list(opts))

    def test_equal_including_wakeup(self):
        self.assertEqual(self.run_tool("--gate"), 0)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["gate"], "pass")
        self.assertEqual(summary["candidate"]["switch_status"], {"visible": 2})
        self.assertEqual(summary["candidate"]["mean_new_fps"], 2)
        with self.assertRaises(SystemExit) as caught:
            self.run_tool()
        self.assertEqual(caught.exception.code, 2)

    def test_absolute_goal(self):
        self.assertEqual(self.run_tool("--require-30"), 1)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["violations"]["motion.insufficient_steady_evidence"], 2)
        self.assertIsNone(summary["candidate"]["steady_eq30_pct"])

    def test_typing_losing_nine_of_ten_same_quality(self):
        for side in c.SIDES:
            d = self.root / side / "abcd"
            (d / "phases.txt").write_text("0 Typing\n1000 Switching\n1100 Idle\n")
            (d / "opportunities.csv").write_text("at_us,source_changed\n"+"".join(
                f"{i*100000},true\n" for i in range(11)))
            (d / "freshness.csv").write_text(
                "phase,end_us,current_source,captured_us,captured_source\n"
                "1,1000000,10,900000,10\n2,1100000,11,1000000,11\n3,2000000,11,1000000,11\n")
            meta = d / "result.csv"
            meta.write_text(meta.read_text().replace("2.000,4,", "2.000,11,"))
            frames = ["frame_id,captured_us,shown_us,luma_psnr_db\n"]
            for i in range(11):
                shown = f"{i*100000},40" if side == "baseline" or i >= 9 else "NA,NA"
                frames.append(f"{i+1},{i*100000},{shown}\n")
            (d / "frames.csv").write_text("".join(frames))
        self.assertEqual(self.run_tool("--gate"), 1)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["baseline"]["typing_coverage_pct"], 100)
        self.assertEqual(summary["candidate"]["typing_coverage_pct"], 10)
        self.assertEqual(summary["candidate"]["typing_final_missing"], 0)
        self.assertEqual(summary["violations"]["typing.lost_sources"], 2)
        self.assertEqual(len(list(c.read(self.out / "typing.csv"))), 2)

    def test_virtual_decode_matching(self):
        marker = self.root / "candidate/abcd/virtual-decode.txt"
        marker.write_text("fixed 10000\n")
        with self.assertRaises(SystemExit) as err:
            self.run_tool()
        self.assertEqual(err.exception.code, 2)
        other = self.root / "baseline/abcd/virtual-decode.txt"
        other.write_text("fixed 5000\n")
        with self.assertRaises(SystemExit):
            self.run_tool()
        other.write_text(marker.read_text())
        self.assertEqual(self.run_tool("--gate"), 0)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["virtual_decode_worlds"], 1)

    def test_unknown_cannot_pass_gate(self):
        for side in c.SIDES:
            d = self.root / side / "abcd"
            ops = d / "opportunities.csv"
            ops.write_text(ops.read_text().replace("1000000,true", "1000000,false"))
            fresh = d / "freshness.csv"
            fresh.write_text(fresh.read_text().replace(",3,", ",2,").replace(",3\n", ",2\n"))
        self.assertEqual(self.run_tool("--gate"), 1)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["violations"]["switches.target_unknown"], 2)
        self.assertIsNone(summary["candidate"]["switch_all_p95_ms"])

    def test_historical_first_send_marker(self):
        d = self.root / "baseline/abcd"
        timeline = [f"{t},true" for t in range(0, 1_050_001, 50_000)]
        (d / "opportunities.csv").write_text("at_us,source_changed\n"+"\n".join(timeline)+"\n")
        (d / "freshness.csv").write_text(
            "phase,end_us,current_source,captured_us,captured_source\n"
            "1,1000000,20,50000,2\n2,1100000,21,1000000,21\n3,2000000,21,1200000,21\n")
        trace = c.load(d)
        self.assertEqual(trace.initial_marker_us, 1_050_000)
        self.assertEqual(trace.changes[-1], 1_000_000)
        self.assertEqual(len(trace.changes), 21)
        # A second unexplained change is not an initial-send marker.
        with (d / "opportunities.csv").open("a") as f:
            f.write("1090000,true\n")
        with self.assertRaises(ValueError):
            c.load(d)

    def test_nested_and_manifest(self):
        for parent, group in zip(c.SIDES, ("normal", "slow")):
            root = self.root / parent
            (root / group).mkdir()
            (root / "abcd").rename(root / group / "abcd")
        manifest = self.root / "manifest.csv"
        manifest.write_text("name\nexample\nmissing\n")
        with self.assertRaises(SystemExit):
            self.run_tool("--manifest", str(manifest))
        manifest.write_text("name\nexample\n")
        self.assertEqual(self.run_tool("--manifest", str(manifest), "--gate"), 0)

    def test_missing_switch(self):
        path = self.root / "candidate/abcd/frames.csv"
        path.write_text(path.read_text().replace("1001000,31", "NA,NA")
                        .replace("1200000,40", "NA,NA"))
        self.assertEqual(self.run_tool("--gate"), 1)
        summary = json.loads((self.out / "summary.json").read_text(encoding="utf-8"))
        self.assertEqual(summary["candidate"]["switch_status"], {"not_shown": 2})
        self.assertIsNone(summary["candidate"]["switch_visible_p95_ms"])
        self.assertEqual(summary["candidate"]["switch_all_p95_ms"], "+inf")
        self.assertEqual(summary["candidate"]["still_missing"], 2)

    def test_different_sources(self):
        path = self.root / "candidate/abcd/opportunities.csv"
        path.write_text(path.read_text().replace("50000,true", "49999,true"))
        with self.assertRaises(SystemExit) as caught:
            self.run_tool()
        self.assertEqual(caught.exception.code, 2)
        self.assertFalse(self.out.exists())

    def test_invalid_pause(self):
        with self.assertRaises(SystemExit) as caught:
            self.run_tool("--gui-pause-ms", "8:-1")
        self.assertEqual(caught.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
