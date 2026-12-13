"""用归档的 H.264 实显序列和最小反例验收清晰后的画质保持。"""
import csv
import gzip
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("frame_quality.py")
BENCH = SCRIPT.resolve().parents[1] / "crates/e2e/bench/mmsys-startup"
ARCHIVE = BENCH / "observations/replay-4fc78650"
HEADER = ("world_hash,seed,session,screen,source,event,at_us,frame_id,"
          "captured_source,captured_us,luma_psnr_db,extra").split(",")


def event(at, db=None, *, source=1, session=1, screen=1, captured=None, when=None):
    if db in (None, "end"):
        return [session, screen, source, db or "source", at, "NA", "NA", "NA", "NA"]
    return [session, screen, source, "shown", at, 1, source if captured is None else captured,
            at if when is None else when, db]


def rows(*events, world="0123456789abcdef"):
    for n, record in enumerate(events, 1):
        row = [world, 1, *record, "extra"]
        if row[5] == "shown":
            row[7] = n
        yield row


def archived():
    # 归档只有显示时刻和 PSNR。静止桌面只有一代，序号和采集时间仅为测试占位。
    frames = {path.stem: [] for path in (ARCHIVE / "drops").glob("*.world")}
    frames["8db36a7beb3656ac"] = []
    frames["b506c677f5db9cba"] = []
    with (ARCHIVE / "q0635-frames.csv").open() as q, gzip.open(
            ARCHIVE / "extra-frames.csv.gz", "rt") as extra:
        for stream in (q, extra):
            for row in csv.DictReader(stream):
                if row["world_hash"] in frames:
                    frames[row["world_hash"]].append(event(row["shown_us"], row["luma_psnr_db"]))
    for world, shown in frames.items():
        yield from rows(event(0), *shown, event(9_999_900, "end"), world=world)


class Quality(unittest.TestCase):
    def replay(self, data, expected=0, header=HEADER):
        with tempfile.TemporaryDirectory() as tmp:
            source, out = Path(tmp) / "frames.csv", Path(tmp) / "quality"
            with source.open("w", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(header)
                writer.writerows(data)
            result = subprocess.run([sys.executable, "-I", SCRIPT, source, out],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, expected, result.stderr)
            if expected == 2:
                self.assertIn("行", result.stderr)
                self.assertFalse(out.exists())
                return
            with (out / "summary.csv").open() as summary, (out / "drops.csv").open() as drops:
                return list(csv.DictReader(summary)), list(csv.DictReader(drops))

    def test_real_changes_wait_for_a_matching_or_newer_capture(self):
        summary, _ = self.replay(rows(
            event(0), event(1, 38), event(10, source=2),
            event(15, 39, source=2, captured=1, when=5),
            event(20, source=3), event(50, 37, source=3, when=25),
            event(60, source=4), event(90, "end", source=4)), 1)
        self.assertEqual([r["covered_us"] for r in summary], ["1", "50", "50", "NA"])
        self.assertEqual([r["wait_us"] for r in summary], ["1", "40", "30", "NA"])
        self.assertEqual(summary[-1]["pending_us"], "30")

    def test_wait_does_not_cross_screen_or_session(self):
        summary, _ = self.replay(rows(event(0), event(10, screen=2),
                                      event(12, 38, screen=2), event(20, "end", screen=2)), 1)
        self.assertEqual([r["wait_us"] for r in summary], ["NA", "2"])
        self.assertEqual([r["pending_us"] for r in summary], ["10", "NA"])

    def test_seven_regressions_and_control(self):
        summary, drops = self.replay(archived(), 1)
        self.assertEqual(len(summary), 8)
        self.assertEqual(len(drops), 7)
        self.assertEqual({d["world_hash"]: (d["drop_us"], d["recovery_us"]) for d in drops}, {
            "8db36a7beb3656ac": ("1952942", "2673507"),
            "d661b768b8e87f29": ("9506455", "NA"),
            "789fd8dc365c15de": ("6591737", "9163756"),
            "15edc0e2b7ae56bd": ("9511693", "NA"),
            "5e91abf1dd47be69": ("7015941", "NA"),
            "347b2cf083c74dbe": ("7655075", "NA"),
            "427b0e6a4249c398": ("7325095", "NA"),
        })
        for d in drops:
            if d["recovery_us"] == "NA":
                self.assertEqual(d["cut_by"], "end")
                self.assertEqual(int(d["observed_us"]), 9_999_900 - int(d["drop_us"]))
        self.assertEqual(sorted(d["observed_us"] for d in drops if d["recovery_us"] != "NA"),
                         ["2572019", "720565"])
        control, = [s for s in summary if s["failures"] == "NA"]
        self.assertEqual((control["world_hash"], control["first36_us"], control["first38_us"]),
                         ("b506c677f5db9cba", "4610553", "4801379"))
        self.assertEqual((control["low_us"], control["longest_low_us"]), ("0", "0"))

    def test_repeated_drops_ignore_initial_blur_and_merge_adjacent_low_frames(self):
        (s,), (first, last) = self.replay(rows(
            event(0), event(1, 10), event(2, 36), event(5, 35.999), event(9, 23),
            event(11, 38), event(14, 35), event(15, "end")), 1)
        self.assertEqual((s["first36_us"], s["first38_us"], s["end_state"]), ("2", "11", "low"))
        self.assertEqual((s["low_us"], s["longest_low_us"], s["min_db"]), ("7", "6", "23.0"))
        self.assertEqual((first["drop_frame_id"], first["recovery_frame_id"]), ("4", "6"))
        self.assertEqual((first["min_db"], first["observed_us"]), ("23.0", "6"))
        self.assertEqual((last["recovery_us"], last["observed_us"]), ("NA", "1"))

    def test_only_positive_display_intervals_count(self):
        (s,), drops = self.replay(rows(
            event(0), event(1, 39), event(1, 30), event(2, 36),
            event(3, 20), event(3, 37), event(4, 30), event(4, "end")))
        self.assertEqual((s["first36_us"], s["first38_us"], s["end_db"]), ("2", "NA", "37.0"))
        self.assertEqual(drops, [])

    def test_missing_picture_never_clear_and_wrong_source_are_distinct(self):
        for middle, reason in [([], "no_picture"), ([event(1, 35)], "never36"),
                               ([event(1, 41, captured=2)], "wrong_source"),
                               ([event(1, 41, screen=2)], "wrong_source")]:
            with self.subTest(reason=reason):
                (s,), drops = self.replay(rows(event(0), *middle, event(5, "end")), 1)
                self.assertEqual(s["failures"], reason)
                self.assertEqual((s["first36_us"], s["low_us"]), ("NA", "NA"))
                self.assertEqual(drops, [])

    def test_content_change_screen_switch_and_reconnect_cut_open_drops(self):
        for switch in (dict(source=2), dict(screen=2), dict(session=2)):
            with self.subTest(switch=switch):
                (old, new), (drop,) = self.replay(rows(
                    event(0), event(1, 38), event(2, 34), event(5, **switch),
                    event(6, 35, **switch), event(7, 37, **switch), event(8, "end", **switch)), 1)
                self.assertEqual((drop["cut_by"], drop["observed_us"], drop["recovery_us"]),
                                 ("source", "3", "NA"))
                self.assertEqual((old["failures"], new["first36_us"]), ("drop", "7"))
                self.assertEqual((new["first38_us"], new["low_us"]), ("NA", "0"))

    def test_disconnect_and_subsequent_session_cannot_supply_recovery(self):
        summary, (d,) = self.replay(rows(
            event(0), event(1, 38), event(2, 32), event(4, "end"),
            event(8, session=2), event(9, 38, session=2), event(10, "end", session=2)), 1)
        self.assertEqual(len(summary), 2)
        self.assertEqual((d["cut_by"], d["observed_us"], d["recovery_us"]), ("end", "2", "NA"))

    def test_in_flight_update_is_not_a_first_hit_or_a_drop_on_new_content(self):
        summary, drops = self.replay(rows(
            event(0), event(2, source=2), event(3, 38, source=2, captured=1, when=1),
            event(4, 28, source=2), event(5, 36, source=2), event(6, "end", source=2)))
        self.assertEqual([s["first36_us"] for s in summary], ["NA", "5"])
        self.assertEqual(drops, [])

    def test_stale_picture_or_rollback_and_foreign_capture(self):
        late = event(5, 42, source=2, captured=1, when=1)
        for middle, reason in [([], "stale"), ([late], "stale"),
                               ([event(4, 38, source=2), late, event(6, 36, source=2)], "stale"),
                               ([event(4, 38, source=2, when=1)], "wrong_source")]:
            with self.subTest(middle=middle):
                (_, new), drops = self.replay(rows(
                    event(0), event(1, 38), event(2, source=2), *middle,
                    event(7, "end", source=2)), 1)
                self.assertEqual(new["failures"], reason)
                self.assertEqual(drops, [])

    def test_wrong_source_cuts_low_interval_without_recovery_or_filling_the_gap(self):
        (s,), (d,) = self.replay(rows(
            event(0), event(1, 36), event(2, 31), event(3, 42, session=2),
            event(10, 38), event(11, "end")), 1)
        self.assertEqual((d["observed_us"], d["recovery_us"], d["cut_by"]),
                         ("1", "NA", "wrong_source"))
        self.assertEqual((s["failures"], s["first38_us"]), ("drop|wrong_source", "10"))

    def test_in_flight_not_marked_stale_before_a_new_change(self):
        summary, _ = self.replay(rows(
            event(0), event(1, 38), event(2, source=2), event(3, source=3),
            event(4, 38, source=3), event(5, "end", source=3)))
        self.assertEqual(summary[1]["end_state"], "in_flight")
        self.assertEqual(summary[1]["first36_us"], "NA")

    def test_zero_length_recovery_cannot_split_a_low_interval(self):
        (s,), (d,) = self.replay(rows(
            event(0), event(1, 36), event(2, 31), event(3, 38), event(3, 34),
            event(6, 36), event(7, "end")), 1)
        self.assertEqual((s["first38_us"], s["low_us"], d["recovery_us"]), ("NA", "4", "6"))

    def test_corrupt_columns_and_unknown_event(self):
        self.replay([], 2, header=HEADER[1:])
        self.replay([], 2, header=[*HEADER, "event"])
        first, last = rows(event(0), event(5, "end"))
        self.replay([first[:-1], last], 2)
        for index, value in [(3, "NA"), (5, "unknown")]:
            self.replay([[*first[:index], value, *first[index + 1:]], last], 2)

    def test_invalid_or_incomplete_sequence_produces_no_report(self):
        for events in ([], [event(0)], [event(0), event(2, 38), event(1, "end")],
                       [event(0), event(1, 38, when=2), event(3, "end")],
                       [event(1, 38), event(3, "end")],
                       [event(0), event(1, "NA"), event(3, "end")],
                       [event(0), event(1, "nan"), event(3, "end")],
                       [event(0), event(1, -1), event(3, "end")],
                       [event(0), event(1, "end", screen=2)],
                       [event(0), event(1, source=3), event(3, "end", source=3)],
                       [event(0), event(1, 38, when=-1), event(3, "end")]):
            with self.subTest(events=events):
                self.replay(rows(*events), 2)


if __name__ == "__main__":
    unittest.main()
