"""Regression cases for the offline scheduler audit."""
from pathlib import Path
import tempfile
import unittest

from network_plan_audit import forecast, held_rows, pending_checks, response_rows, save, trace_rows


def attempt(at, **overrides):
    fields = dict(at_us=str(at), source_changed="false", pending_change="false",
                  encoder_request="true", view_change="false", restore_native="false",
                  loss_notice="false", decision="start", encoding="false", due="true",
                  recent_bytes="20", reference_reserve="10", rate_window_bytes="100",
                  frame_floor_bytes="110", queued_original="0", queued_parity="0",
                  queued_repair="0", queued_probe="0", queued_bytes="0", pacer_busy="false",
                  change_age_us="0", local_queue_us="0", local_limit_us="100",
                  observed_queue_us="NA", service_bps="1000", quote_bps="1000",
                  pacing_bps="2000", rate_age_us="NA")
    return {**fields, **overrides}


def coded(at, cost, **overrides):
    frame = dict(frame_id=str(at), captured_us=str(at), encoded_us=str(at+1),
                 key="false", lost_ids="", budget_bytes="10", payload_bytes=str(cost))
    return {**frame, **overrides}


class AuditTest(unittest.TestCase):
    def test_shared_frame_invalid_capture_and_uncovered_change(self):
        events = [dict(event="source", at_us=t) for t in [0, 10, 20]]
        events += [
            dict(event="shown", at_us=50, captured_us=9, captured_source=3, frame_id=1),
            dict(event="shown", at_us=50, captured_us=25, captured_source=3, frame_id=2),
            dict(event="source", at_us=60),
        ]
        rows = [dict(source=n, start_us=t, covered_us=50, wait_us=50-t)
                for n, t in [(2, 10), (3, 20)]]
        rows.append(dict(source=4, start_us=60, covered_us=None))
        result = list(response_rows(events, rows))
        self.assertEqual([r["frame"] for r in result], [2, 2, None])
        self.assertEqual([r["pre_capture_us"] for r in result], [15, 5, None])
        self.assertEqual([r["after_capture_us"] for r in result], [25, 25, None])
        self.assertIsNone(result[2]["response_us"])

    def test_cost_warning_uses_only_prior_completed_static_outputs(self):
        attempts = [attempt(i) for i in [0, 2, 4, 6, 8, 10, 12, 600_000]]
        attempts.insert(3, attempt(5, source_changed="true", decision="cadence"))
        frames = {int(a["at_us"]): coded(int(a["at_us"]), 81) for a in attempts}
        frames[2] = coded(2, 81, encoded_us="5")
        frames[8] = coded(8, 81, key="true")
        rows = list(forecast(attempts, frames))
        self.assertEqual([r["history_warn"] for r in rows], [0, 1, 0, 0, 0, 1, 0])
        self.assertEqual(rows[0]["payload_over_headroom"], 1)
        self.assertEqual(rows[0]["quote_warn"], 0)
        self.assertTrue(all(r["limit"] == 110 and r["prior_in_flight"] == 30 for r in rows))

    def test_clock_and_quality_must_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            frame = coded(0, 20, shown_us="50", luma_psnr_db="41")
            save(path / "frames.csv", [frame])
            events = [dict(event="source", at_us="0"),
                      dict(event="shown", at_us="50", captured_us="0", frame_id="0",
                           luma_psnr_db="40")]
            with self.assertRaisesRegex(ValueError, "source clock"):
                list(trace_rows(path, events, [attempt(0)]))
            with self.assertRaisesRegex(ValueError, "unmatched capture"):
                list(trace_rows(path, events, [attempt(0, source_changed="true")]))

    def test_reference_wait_joins_the_release_not_the_later_frame(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            save(path / "pacing.csv", [dict(seq=7, frame=3, kind="original"),
                                       dict(seq=8, frame=2, kind="rtx")])
            save(path / "debug.csv", [
                dict(event="receive", seq=7, at_us=50, detail="held=1 assembled=0"),
                dict(event="receive", seq=8, at_us=80, detail="held=0 assembled=2"),
            ])
            for when, kind in [(80, "rtx"), (81, None), ("NA", None)]:
                save(path / "frames.csv", [coded(3, 12, shown_us=when, trigger_frame=2)])
                row, = held_rows(path)
                self.assertEqual(row["trigger_kind"], kind)
                self.assertEqual(row["hold_to_show_us"], None if when == "NA" else when-50)

    def test_pending_distinguishes_probe_and_flight(self):
        attempts = [
            attempt(2, source_changed="true", pending_change="true"),
            attempt(4, source_changed="true", pending_change="true", decision="in_flight",
                    recent_bytes="105", queued_probe="1200", local_queue_us="120", pacer_busy="true"),
            attempt(6, pending_change="true", decision="in_flight", recent_bytes="105"),
        ]
        result = list(pending_checks(attempts))
        self.assertEqual([r["excess_bytes"] for r in result], [5, 5])
        self.assertEqual([r["empty"] for r in result], [0, 1])
        attempts[2]["queued_bytes"] = "1"
        with self.assertRaisesRegex(ValueError, "queued bytes mismatch"):
            list(pending_checks(attempts))


if __name__ == "__main__":
    unittest.main()
