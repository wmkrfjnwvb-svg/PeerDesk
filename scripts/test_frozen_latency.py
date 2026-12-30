"""独立生成 crossplay 的 CSV、摘要和原始记录，覆盖首图配对与逐轮验收。"""
import csv
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from frozen_latency import evaluate


BUILD = "a" * 64


def table(path, columns, rows):
    with path.open("w", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(columns.split())
        writer.writerows(rows)


def run(path, minute, *, late=3, trace=False, byte_count=100, drop=None,
        restore=44, digest="b", stall=False):
    evidence = path / "evidence"
    evidence.mkdir(parents=True, exist_ok=True)
    env = dict(PEERDESK_CROSS_SCENE="switch", PEERDESK_CROSS_LINK="steady",
               PEERDESK_CROSS_SEED="3", PEERDESK_LOSSLESS_INPUT="auto")
    meta = dict(env=env, sha256=BUILD, experimental={"TEST": str(int(path.name == "B"))},
                mode="auto", start_utc=f"2026-12-30T09:{minute:02}:00Z")
    (path / "run.json").write_text(json.dumps(meta))
    (path / "exit.txt").write_text("0\n")
    log = [f"case=Switch,Steady,3,{str(trace).lower()}", f"window={minute},10000000",
           f"session=40000,72,0,74,0,0,0,0,{byte_count},30,150"]
    sources, frames, ops = [], [], []
    for op in range(73):
        planned = max(0, op - 1) * 100000
        wait = 60001 if 0 < op <= late else 60000
        sent = planned + minute + 1000 + (150000 if op >= 50 and stall else 0)
        shown = sent + wait if op else 100
        db = 41.999999999 if op == drop else 42
        drawn, picked = (sent + 22000, sent + 23000) if op else ("", 10)
        source = [op, op, 0, planned, planned, "SHA256:" + digest * 64]
        sources.append([*source, drawn, picked, op + 1, shown, db])
        log.append("source=" + ",".join(map(str, source)))
        frames.append([op + 1, shown, 640, 360, 1, "nv12", op, 0, db, op, 0])
        if op:
            ops.append([op, op - 1, sent, sent + 20000, op, op, 0, op + 1,
                        shown, db, wait, drawn, picked])
            log += [f"sent={op},{sent}", f"injected={op},{sent + 20000}",
                    f"first={op},{op},{op + 1},{wait}"]
    frames.append([74, shown + 1, 640, 360, 1, "nv12", 72, 1, restore, 72, 0])
    for row in frames:
        log.append("shown=" + ",".join(map(str, [*row[:7], row[8]])))
    log.append("test result: ok. 1 passed;")
    data = "\n".join(log).encode()
    (path / "run.log").write_bytes(data)
    summary = dict(scene="Switch", link="Steady", seed=3, trace=trace, start_us=minute,
                   end_us=10000000, errors=[], missing=[], local_gate=False, rtt_us=40000,
                   sent=72, unacked=0, delivered=74, expired=0, bad=0, corrupt=0, recovered=0,
                   media_bytes=byte_count, up_bytes=30, down_bytes=150, changes=72,
                   matched=72, changed_shown=72, unreadable=0, late=late,
                   p95_us=60001 if late > 3 else 60000, op_p10_db=42, p10_db=42,
                   ops_lt43=72, frames_lt43=73, op_gap_us=250000 if stall else 100000,
                   change_gap_us=250000 if stall else 100000, op_freezes=int(stall),
                   change_freezes=int(stall), log_sha256=hashlib.sha256(data).hexdigest())
    (evidence / "summary.json").write_text(json.dumps(summary))
    table(evidence / "sources.csv", "source op subframe planned_us due_us sha256 drawn_us "
          "picked_us first_frame first_us first_db", sources)
    table(evidence / "frames.csv", "frame shown_us width height ready kind source occurrence db "
          "op subframe", frames)
    table(evidence / "operations.csv", "op input_seq offset_us injected_us first_planned_source "
          "source subframe frame shown_us psnr_db to_pixel_us drawn_us picked_us", ops)


class FrozenLatency(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.paths = [Path(tmp.name) / str(i) for i in range(5)]
        self.pair = self.paths[0]
        self.write(0)

    def write(self, i, **options):
        run(self.paths[i] / "A", 2 * i + i % 2, late=4)
        run(self.paths[i] / "B", 2 * i + 1 - i % 2, **options)

    def result(self):
        return evaluate([self.pair], isolated=True, baseline=BUILD)["pairs"][0]

    def test_rank_69_each_round_and_no_absolute_quality_floor(self):
        for i in range(1, 5):
            self.write(i)
        result = evaluate(self.paths, isolated=True, baseline=BUILD)
        self.assertTrue(result["scene_pass"], result)
        self.assertEqual(result["pairs"][0]["B"]["p95_us"], 60000)
        self.assertEqual(result["pairs"][0]["B"]["ops_lt43"], 72)
        self.assertFalse(evaluate(self.paths, isolated=False, baseline=BUILD)["scene_pass"])
        self.assertFalse(evaluate(self.paths[:4], isolated=True, baseline=BUILD)["scene_pass"])
        self.assertFalse(evaluate(self.paths, isolated=True, baseline="0" * 64)["scene_pass"])
        self.assertFalse(evaluate(self.paths[:4] + [self.pair], isolated=True, baseline=BUILD)["scene_pass"])
        self.write(3, late=4)
        result = evaluate(self.paths, isolated=True, baseline=BUILD)
        self.assertFalse(result["scene_pass"])
        self.assertEqual(result["pairs"][3]["B"]["p95_us"], 60001)

    def test_diagnostic_and_regressions(self):
        self.write(0, trace=True)
        run(self.pair / "A", 0, late=4, trace=True)
        self.assertEqual(self.result()["status"], "diagnostic")
        for key, value, cause in [("drop", 2, "lower_ops"), ("restore", 43, "lower_frames"),
                                  ("byte_count", 101, "media_bytes"), ("stall", True, "op_freezes")]:
            with self.subTest(key):
                self.write(0, **{key: value})
                result = self.result()
                self.assertEqual(result["status"], "failed", result)
                self.assertIn(cause, result["regressions"])

    def test_source_digest_and_first_frame(self):
        self.write(0, digest="c")
        self.assertEqual(self.result()["status"], "invalid")
        self.write(0)
        path = self.pair / "B/evidence/operations.csv"
        with path.open() as stream:
            rows = list(csv.reader(stream))
        rows[-1][7:11] = ["74", str(int(rows[-1][8]) + 1), "44", "60001"]
        table(path, " ".join(rows[0]), rows[1:])
        self.assertEqual(self.result()["status"], "invalid")

    def test_baseline_switch_and_metadata_must_agree(self):
        path = self.pair / "A/run.json"
        original = json.loads(path.read_text())
        for key, value in [("mode", "h264"), ("experimental", {"TEST": "2"}),
                           ("experimental", {"TEST": "0", "OTHER": "0"}),
                           ("start_utc", "2026-12-30T09:00:58Z")]:
            with self.subTest(key=key, value=value):
                path.write_text(json.dumps({**original, key: value}))
                self.assertEqual(self.result()["status"], "invalid")
        path.write_text(json.dumps({**original, "experimental": {"TEST": "1"}}))
        self.assertEqual(self.result()["status"], "diagnostic")

    def test_summary_and_log_integrity(self):
        path = self.pair / "A/evidence/summary.json"
        original = json.loads(path.read_text())
        for key, value in [("rtt_us", 45001), ("p95_us", 60000), ("late", 3),
                           ("op_gap_us", 0), ("up_bytes", -1), ("down_bytes", float("nan")),
                           ("errors", ["missing_pixel"]), ("missing", [20]), ("trace", 0)]:
            with self.subTest(key):
                path.write_text(json.dumps({**original, key: value}))
                self.assertEqual(self.result()["status"], "invalid")
        path.write_text(json.dumps(original))
        (self.pair / "A/run.log").write_text("short")
        self.assertEqual(self.result()["status"], "invalid")

    def test_same_order_cannot_pass(self):
        run(self.paths[1] / "A", 2, late=4)
        run(self.paths[1] / "B", 3)
        result = evaluate(self.paths[:2], isolated=True, baseline=BUILD)
        self.assertEqual(result["pairs"][1]["status"], "invalid")

    def test_bad_rows_never_count_as_rounds(self):
        for name in ("operations", "frames", "sources"):
            path = self.pair / f"B/evidence/{name}.csv"
            with path.open() as stream:
                header, *rows = csv.reader(stream)
            for bad in [rows[:-1], rows[:1] + rows, [rows[1], rows[0], *rows[2:]]]:
                table(path, " ".join(header), bad)
                self.assertEqual(self.result()["status"], "invalid")
            for value in ("nan", "inf", "-inf", "1e999", ""):
                bad = [rows[0].copy(), *rows[1:]]
                key = {"operations": "psnr_db", "frames": "db", "sources": "first_db"}[name]
                bad[0][header.index(key)] = value
                table(path, " ".join(header), bad)
                self.assertEqual(self.result()["status"], "invalid")
            table(path, " ".join(header), rows)
        self.assertEqual(self.result()["status"], "passed")


if __name__ == "__main__":
    unittest.main()
