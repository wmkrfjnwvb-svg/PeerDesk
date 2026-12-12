"""Exercise the desktop gate through its public CLI."""

import csv
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("compare_desktop_metrics.py")
BASE = dict(
    world_hash="a", name="office, WAN", seed=7, codec="h264", width=1440, height=900,
    phase=1, phase_count=1, action="idle", requested_source_fps=25, source_frames=50,
    duration_us=2000000, frames_shown=10, displayed_fps=5, sent_datagram_bytes=1000,
    sent_datagram_bps=4000, first_picture_ms=1000, first_shown_psnr=38, sharp_ms=1000,
    shown_psnr_p10=36, shown_psnr_p50=39, end_psnr=40, blurry_ms=0,
    capture_to_display_p50_ms=50, capture_to_display_p95_ms=62, max_wait_ms=100,
    freezes=1, session_bad=0,
)
FIRST = dict(BASE, phase_count=2)
SECOND = dict(FIRST, phase=2, action="video", sharp_ms="NA")


class DesktopGate(unittest.TestCase):
    def check(self, before, after, status, *flags, manifest=None, header=None, old_header=None):
        with tempfile.TemporaryDirectory() as directory:
            def write(name, rows, fields):
                path = Path(directory) / name
                if isinstance(rows, str):
                    path.write_text(rows, encoding="utf-8", newline="")
                    return path
                with path.open("w", newline="", encoding="utf-8") as stream:
                    writer = csv.DictWriter(stream, fields, extrasaction="ignore")
                    writer.writeheader()
                    writer.writerows(rows)
                return path

            args = [sys.executable, "-B", SCRIPT, write("old.csv", before, old_header or BASE),
                    write("new.csv", after, header or BASE), *flags]
            if manifest is not None:
                args.extend(["--manifest", write("plan.csv", manifest, manifest[0])])
            run = subprocess.run(args, text=True, capture_output=True, check=False)
            output = run.stdout + run.stderr
            self.assertEqual(run.returncode, status, output)
            self.assertNotIn("Traceback", output)
            return output

    def test_pair_only_the_same_real_sender_settings(self):
        settings = dict(target_fps="144", quality="hd", usage_mode="design")
        new = dict(BASE, **settings, sender_fps="30")
        headers = dict(old_header=new, header=new)
        self.check([new], [new], 0, manifest=[dict(name=BASE["name"], **settings)], **headers)
        self.check([BASE], [new], 2, header=new)
        missing = dict(new, sharp_ms="NA")
        self.check([missing], [missing], 2, **headers)
        self.check([new], [new], 2, manifest=[dict(name=BASE["name"])], **headers)
        for bad in [dict(quality="smooth"), dict(target_fps="30"),
                    dict(usage_mode="everyday", sender_fps="144"), dict(sender_fps="144")]:
            self.check([new], [dict(new, **bad)], 2, **headers)
        for bad in [dict(quality="nope"), dict(target_fps="120"), dict(usage_mode="custom")]:
            row = dict(new, **bad)
            self.check([row], [row], 2, **headers)

    def test_unlabelled_or_mixed_first_flight_arms_are_not_the_same_run(self):
        old = dict(BASE, first_flight="wire24")
        changed = dict(old, first_flight="verified")
        headers = dict(header=old, old_header=old)
        self.check([old], [old], 0, **headers)
        self.check([old], [changed], 2, **headers)
        self.check([old], [BASE], 2, old_header=old)
        self.check([old], [dict(old, first_flight="")], 2, **headers)
        mixed = [dict(FIRST, first_flight="wire24"), dict(SECOND, first_flight="verified")]
        self.check(mixed, mixed, 2, **headers)

    def test_manifest_rejects_shared_wrong_hash_duration_or_sender(self):
        row = dict(BASE, target_fps="144", quality="hd", usage_mode="design", sender_fps="30")
        manifest = {k: row[k] for k in ("name", "world_hash", "target_fps", "quality",
                                       "usage_mode", "sender_fps")}
        manifest.update(seconds=2, source_fps=25)
        headers = dict(header=row, old_header=row)
        self.check([row], [row], 0, manifest=[manifest], **headers)
        for bad in (dict(world_hash="b"), dict(seconds=3), dict(sender_fps="144")):
            with self.subTest(bad=bad):
                self.check([row], [row], 2, manifest=[dict(manifest, **bad)], **headers)
        # The manifest length covers the whole world, not an individual phase.
        self.check([FIRST, SECOND], [SECOND, FIRST], 0,
                   manifest=[dict(name=BASE["name"], seconds=4, phases=2)])

    def test_manifest_uses_nominal_source_frames_when_360_hz_ticks_are_truncated(self):
        duration = 1440 * (1_000_000 // 360)
        row = dict(BASE, requested_source_fps=360, source_frames=1440, duration_us=duration,
                   displayed_fps=10 * 1e6 / duration, sent_datagram_bps=1000 * 8e6 / duration)
        self.check([row], [row], 0, manifest=[dict(name=row["name"], seconds=4)])

    def test_exact_pairs_in_any_order_and_improvements(self):
        self.check([FIRST, SECOND], [SECOND, FIRST], 0, "--startup")
        self.check([BASE], [dict(BASE, displayed_fps=6, frames_shown=12, freezes=0,
                                 sent_datagram_bytes=999, sent_datagram_bps=3996)], 0)

    def test_no_offset_between_worlds_phases_or_metrics(self):
        other = dict(BASE, world_hash="b", seed=8)
        result = self.check(
            [FIRST, SECOND, other],
            [dict(FIRST, max_wait_ms=0),
             dict(SECOND, max_wait_ms="100.000000000000000001", end_psnr=41),
             dict(other, max_wait_ms=1, end_psnr="39.999999999999999999")], 1)
        self.assertIn("max_wait_ms", result)
        self.assertIn("end_psnr", result)
        self.assertIn("phase=2", result)

    def test_bitrate_cannot_buy_or_hide_a_regression(self):
        self.check([BASE], [dict(BASE, sent_datagram_bytes=1001, sent_datagram_bps=4004,
                                 end_psnr=44)], 1)
        cheaper = dict(BASE, sent_datagram_bytes=999, sent_datagram_bps=3996)
        self.check([BASE], [dict(cheaper, frames_shown=9, displayed_fps=4.5)], 1)
        self.check([BASE], [dict(cheaper, shown_psnr_p10=35)], 1)

    def test_rate_rounding_cannot_hide_an_extra_byte(self):
        amount = 2 ** 53
        old = dict(BASE, sent_datagram_bytes=amount, sent_datagram_bps=amount * 4)
        self.check([old], [dict(old, sent_datagram_bytes=amount + 1)], 1)

    def test_incomplete_or_mismatched_pairs(self):
        for rows in ([], [BASE, BASE], [dict(BASE, seed=8)], [dict(BASE, world_hash="b")],
                     [dict(BASE, width=1441)], [FIRST], [SECOND], [FIRST, SECOND],
                     [FIRST, dict(SECOND, first_picture_ms=90)]):
            with self.subTest(rows=rows):
                self.check([BASE], rows, 2)
        self.check([FIRST], [FIRST], 2)
        self.check([BASE], [BASE], 2, header=[*BASE, "freezes"])
        self.check([BASE], [BASE], 2, header=list(BASE)[:-1])

    def test_manifest_catches_same_missing_world_on_both_sides(self):
        item = dict(name=BASE["name"], seed=7, phases=1, source_fps=25)
        self.check([BASE], [BASE], 0, manifest=[item])
        self.check([BASE], [BASE], 2, manifest=[item, item])
        self.check([BASE], [BASE], 2, manifest=[item, dict(item, name="missing")])
        self.check([BASE], [BASE], 2, manifest=[dict(item, seed=8)])

    def test_equal_unusable_results_are_not_evidence(self):
        for bad in (dict(session_bad=1), dict(frames_shown=0, displayed_fps=0),
                    dict(sharp_ms="NA"), dict(first_shown_psnr="NaN"), dict(end_psnr="inf"),
                    dict(freezes=-1), dict(freezes=0.5), dict(duration_us=0), dict(seed=2 ** 64),
                    dict(capture_to_display_p95_ms=""), dict(sent_datagram_bps=1),
                    dict(displayed_fps=6), dict(codec="h264-l0"), dict(shown_psnr_p10="NA")):
            with self.subTest(bad=bad):
                row = dict(BASE, **bad)
                self.check([row], [row], 2)

    def test_locates_missing_measurement(self):
        result = self.check([BASE], [dict(BASE, sharp_ms="NA")], 2)
        for token in ("office, WAN", "seed=7", "phase=1", "sharp_ms"):
            self.assertIn(token, result)

    def test_rejects_malformed_candidate_csv_row(self):
        header = ",".join(BASE)
        values = ",".join(str(BASE[field]) for field in BASE)
        result = self.check([BASE], header + "\n" + values + ",extra\n", 2)
        self.assertIn("malformed row", result)

    def test_rejects_invalid_phase_values_and_percentiles(self):
        for bad in (
            dict(phase=0),
            dict(duration_us=2000001),
            dict(requested_source_fps=0),
            dict(capture_to_display_p50_ms=63),
            dict(action="video", sharp_ms=1000),
        ):
            with self.subTest(bad=bad):
                row = dict(BASE, **bad)
                self.check([row], [row], 2)

    def test_all_regressions_are_reported(self):
        changes = dict(first_picture_ms=1001, sharp_ms=1001, first_shown_psnr=37,
                       shown_psnr_p10=35, shown_psnr_p50=38, end_psnr=39, blurry_ms=1,
                       capture_to_display_p50_ms=51, capture_to_display_p95_ms=63,
                       freezes=2, max_wait_ms=101)
        result = self.check([BASE], [dict(BASE, **changes)], 1, "--startup")
        for field in changes:
            self.assertIn(field + " ", result)
        self.assertIn("relative FAIL", result)
        self.assertIn("startup FAIL", result)

    def test_startup_is_independent_and_candidate_only(self):
        for change in (dict(first_shown_psnr="37.999"), dict(sharp_ms=1001),
                       dict(first_picture_ms=1001, sharp_ms=1001), dict(blurry_ms=500),
                       dict(action="video", sharp_ms="NA")):
            row = dict(BASE, **change)
            self.check([row], [row], 0)
            result = self.check([row], [row], 1, "--startup")
            self.assertIn("relative PASS", result)
            self.assertIn("startup FAIL", result)
        self.check([dict(BASE, first_shown_psnr=37)], [BASE], 0, "--startup")
        self.check([BASE], [dict(BASE, freezes=2)], 1, "--startup")


if __name__ == "__main__":
    unittest.main()
