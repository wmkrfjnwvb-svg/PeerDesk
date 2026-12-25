"""Tests for mixed, rotated and incomplete controller logs."""
import gzip
import io
from pathlib import Path
import tarfile
import tempfile
import unittest

from latency_ab import HEADER, audit


class LatencyExport(unittest.TestCase):
    def test_mixed_sessions_and_overlapping_archives(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sample.tar.gz"
            with tarfile.open(path, "w:gz") as archive:
                for group, ack, state, sid in [("A", 1, "Off", "bcdef123"),
                                               ("B", 1, "Active", "bcdef124"),
                                               ("B", 0, "Fallback", "bcdef125")]:
                    tag = f"ab_id={sid} ab_group={group} host_ack={ack}"
                    display = (f"latency_ab v=1 role=display id={sid} group={group} "
                               f"host_ack={ack} d3d11={state}")
                    sample = (f"2026-12-24 08:34:05.010Z INFO response_frame_us="
                              f"1/75000,1/75000,2/210001 omitted=0 {tag}")
                    end = (f"latency_ab_summary v=1 {tag} stamped=true responses=3 "
                           "p50_ceil_ms=75 p95_ceil_ms=211 le75=2 gt200=1 unanswered=0 "
                           "input_gap_gt200=0 decode_overflows=0 max_display_gap_us=2000 "
                           "pending_at_close=1")
                    logs = [[display, end]]
                    if ack:
                        logs += [[sample, end], [f"latency_ab v=1 role=host id={sid} group={group}"]]
                    for i, messages in enumerate(logs):
                        body = gzip.compress("\n".join(messages).encode())
                        entry = tarfile.TarInfo(f"{sid}-{i}.log.gz")
                        entry.size = len(body)
                        archive.addfile(entry, io.BytesIO(body))
            a, b, c = [dict(zip(HEADER, r, strict=True)) for r in audit([path, path])]
        self.assertEqual((a["group"], a["detail_n"]), ("A", 3))
        self.assertEqual((b["group"], b["d3d11_seen"], b["host_log"]), ("B", "Active", 1))
        self.assertEqual((b["le75_pct"], b["p95_ms"], b["pending_at_close"]), (66.67, 210.001, "1"))
        self.assertEqual((c["host_ack"], c["coverage"], c["p50_ms"]), ("0", "partial", ""))

    def test_exact_60_boundary_repeated_frames_and_summary_check(self):
        tag = "ab_id=bcdef123 ab_group=B host_ack=1"
        # 第 19 次恰好 60 ms。第 20 次超出 1 µs，和第 19 次共用一帧。
        samples = ",".join([f"{i}/60000" for i in range(1, 20)] + ["19/60001"])
        line = f"response_frame_us={samples} omitted=0 {tag}\n"
        summary = (f"latency_ab_summary v=1 {tag} stamped=true responses=20 "
                   "p50_ceil_ms=60 p95_ceil_ms=60 le75=20 gt200=0 unanswered=0 "
                   "input_gap_gt200=0 decode_overflows=0 max_display_gap_us=20")
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "input.log"
            for suffix in ("", " le60=19 pending_at_close=0", " le60=20"):
                log.write_text(line + summary + suffix, encoding="utf8")
                row, = audit([log])
                r = dict(zip(HEADER, row, strict=True))
                if suffix == " le60=20":
                    self.assertEqual((r["coverage"], r["p95_le60"]), ("partial", ""))
                else:
                    self.assertEqual((r["le60"], r["gt60"], r["le60_pct"]), (19, 1, 95.0))
                    self.assertEqual((r["p95_le60"], r["shared_frame_inputs"]), (1, 2))

    def test_no_summary_or_missing_id_never_infers_success(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "partial.log"
            path.write_text("response_frame_us=1/1000 ab_id=00000000 ab_group=A host_ack=1\n"
                            "response_frame_us=1/500 ab_id=abcd1234 ab_group=B host_ack=1\n"
                            "response_frame_us=3/90\n", encoding="utf-8")
            first, second = [dict(zip(HEADER, r, strict=True)) for r in audit([path])]
        self.assertEqual(first["coverage"], "ambiguous_id")
        self.assertEqual(second["coverage"], "no_summary")
        self.assertEqual(second["p95_ms"], "")


if __name__ == "__main__":
    unittest.main()
