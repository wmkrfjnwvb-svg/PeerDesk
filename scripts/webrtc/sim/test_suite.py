"""Pure roster and evidence tests. No native library or past simulations required."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import inventory
import suite


class Tests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        world = self.root / "input.world"
        world.write_text("world 1\nname ms-02560\nseed 4\nfps 30\nrng_layout 1\n", encoding="utf-8")
        self.index = inventory.Inventory(self.root)
        for namespace in ("published/ms144", "R2/ms144"):
            self.index.add(namespace, "same-id", world, group="ms144")

    def test_path_and_packet_evidence(self):
        rows = [dict(route=i, wire_bytes=100 if i < 2 else 0, media_wire_bytes=60 if i < 2 else 0,
                     quic_wire_bytes=40 if i < 2 else 0, datagrams=2*int(i < 2), delivered=2*int(i < 2),
                     media_drops=0, quic_drops=0, media_pending=0,
                     media_delivered=int(i < 2), quic_delivered=int(i < 2)) for i in range(6)]
        suite.validate_network(rows, False)
        with self.assertRaises(ValueError):
            suite.validate_network(rows, True)
        with self.assertRaises(ValueError):
            suite.validate_network(rows[:-1], False)
        rows[0]["media_pending"] = 1
        with self.assertRaises(ValueError):
            suite.validate_network(rows, False)
        rows[0].update(media_pending=0, wire_bytes=99)
        with self.assertRaises(ValueError):
            suite.validate_network(rows, False)

        rows[0].update(delivered=1, wire_bytes=100, media_delivered=0, media_drops=1)
        with self.assertRaises(ValueError):
            suite.validate_network(rows, False)
        rows[0].update(delivered=0, quic_delivered=0, quic_drops=1)
        with self.assertRaises(ValueError):
            suite.validate_network(rows, False)

    def test_verify_tracks_missing_runs_and_original_families(self):
        rows = list(self.index.rows.values())
        unresolved = [dict(namespace=rows[0]["namespace"], case=rows[0]["case"],
                           reason="uncovered original high fps")]
        inventory.write(self.root / "uncovered.json", unresolved)
        with patch.object(suite, "dataset", return_value=({"revision": "example"}, rows, "seal")), \
                redirect_stdout(io.StringIO()):
            self.assertEqual(suite.verify(self.root), 2)
        report = suite.load(self.root / "summary.json")
        self.assertEqual(report["results"], {"unknown": 6})
        self.assertEqual(report["families"]["Microsoft"], {"unknown": 13})
        self.assertEqual(report["sources"]["ms144"], {"unknown": 13})
        self.assertEqual(set(report["mandatory"].values()), {"unknown"})
        self.assertEqual(report["release"], "unknown")

    def test_uncovered_original_blocks_family_and_simulation(self):
        sample = list(self.index.rows.values())[0]
        rows = [dict(sample, family=g, case=g) for g in ("Microsoft", "4G", "5G")]
        tasks, _ = suite.expand(rows)
        for key in tasks:
            (self.root / "runs" / key).mkdir(parents=True)
        inventory.write(self.root / "uncovered.json", [
            dict(namespace=sample["namespace"], case="Microsoft", reason="original above 60 Hz")])
        with patch.object(suite, "dataset", return_value=({"revision": "example"}, rows, "seal")), \
                patch.object(suite, "audit", return_value=("pass", "ok", "")), \
                redirect_stdout(io.StringIO()):
            self.assertEqual(suite.verify(self.root), 2)
        report = suite.load(self.root / "summary.json")
        self.assertEqual(report["adapted"], "pass")
        self.assertEqual(report["mandatory"]["Microsoft"], "unknown")
        self.assertEqual(report["simulation"], "unknown")

    def test_scope_determined_by_input(self):
        world = self.root / "input.world"
        task = dict(fps=30, mode="marker")
        for a, n, scope, needs in [("idle", 90, "startup", False), ("video", 90, "playback", False),
                                   ("typing", 2, "interaction", True), ("scrolling", 35, "short", True),
                                   ("scrolling", 36, "motion", True)]:
            world.write_text(f"world 1\nrng_layout 1\nfps 30\nphases 1\nphase.0 action={a} frames={n}\n")
            self.assertEqual(suite.requirements(world, task), (scope, needs))
            self.assertEqual(suite.requirements(world, dict(task, mode="replay")), (scope, False))
            self.assertTrue(suite.requirements(world, dict(task, mode="text"))[1])

    def test_timing_requires_deadlines_and_independent_receipts(self):
        evidence = [
            "smoothness fps=30 valid=true cadence=pass verdict=pass input=pass",
            "requirements scope=interaction input_required=true bad=0",
            "freshness r_upper_bound_us=10000 age_limit_us=90000 first_wait_us=6000 "
            "age_p95_us=6000 settled_targets=1 settled_seen=1 settled=pass",
            "tail source=2 generated_us=10000 visible_us=16000 age_us=6000 timely=pass",
            "responses issued=1 visible=1 unloaded_r_us=10000 visible_p95_us=16000",
            "action id=1 issued_us=0 injected_us=8000 changed_us=10000 visible_us=16000",
        ]
        criteria = ("interaction", True, 0, 30, 10000, {1: (0, 8000, 10000)}, {1: 16000})
        suite.validate_timing(evidence, *criteria)
        for i, line in enumerate(evidence):
            with self.subTest(line=line), self.assertRaises(ValueError):
                suite.validate_timing(evidence[:i] + evidence[i+1:], *criteria)
        with self.assertRaises(ValueError):
            suite.validate_timing(evidence, *criteria[:-1], {1: 16001})
        with self.assertRaises(ValueError):
            suite.validate_timing(evidence, *criteria[:-1], {1: 16000, 2: 33334})
        with self.assertRaises(ValueError):
            suite.validate_timing(evidence, *criteria[:4], 11000, *criteria[5:])

    def test_startup_cannot_be_redeemed_by_a_later_repair(self):
        evidence = [
            "smoothness fps=30 valid=true cadence=pass verdict=pass input=unknown",
            "requirements scope=startup input_required=false bad=0 first_picture_us=40000 "
            "first_picture_db=38 clear_us=40000",
            "freshness r_upper_bound_us=10000 age_limit_us=90000 settled=unknown",
            "responses issued=0 visible=0 unloaded_r_us=10000",
        ]
        suite.validate_timing(evidence, "startup", False, 0, 30, 10000)
        evidence[1] = evidence[1].replace("clear_us=40000", "clear_us=400000")
        with self.assertRaises(ValueError):
            suite.validate_timing(evidence, "startup", False, 0, 30, 10000)

    def test_namespaces_keep_every_obligation(self):
        tasks, refs = suite.expand(self.index.rows.values())
        self.assertEqual(len(tasks), 6)
        self.assertEqual(sum(map(len, refs.values())), 12)
        self.assertTrue(all(len(items) == 2 for items in refs.values()))
        with self.assertRaises(ValueError):
            self.index.add("R2/ms144", "same-id", self.root / "input.world")

    def test_incomplete_group_is_not_success(self):
        self.assertEqual(suite.verdict({}), "unknown")
        self.assertEqual(suite.verdict({"pass": 8, "unknown": 1}), "unknown")
        self.assertEqual(suite.verdict({"pass": 8, "fail": 1}), "fail")
        self.assertEqual(suite.verdict({"pass": 1}), "pass")

    def test_a_multi_flow_cannot_be_replaced_by_isolated_replays(self):
        rows = list(self.index.rows.values())
        rows[0]["shared"] = "5.7|1|2|0|false|0|10000000"
        _, refs = suite.expand(rows)
        self.assertTrue(all(items == [rows[1]] for items in refs.values()))

    def test_execution_is_partitioned_and_uses_source_fps_by_default(self):
        rows = list(self.index.rows.values())
        rows[1]["fps"] = 144
        tasks, _ = suite.expand(rows)
        self.assertEqual(len(tasks), 12)
        slices = [{k for k in tasks if int(k, 16) % 3 == i} for i in range(3)]
        self.assertEqual(sum(map(len, slices)), len(tasks))
        self.assertEqual(set.union(*slices), set(tasks))
        for task in tasks.values():
            cmd = suite.command("bin", "world", "out", task)
            self.assertEqual("--fps" in cmd, task["source_fps"] == 144)
            self.assertIn(task["fps"], (30, 60))

    def test_missing_or_corrupt_receipt_cannot_pass(self):
        self.assertEqual(suite.audit(self.root, {}, {}, "plan")[0], "unknown")
        path = self.root / "receipt.json"
        path.write_text(json.dumps({"task": {}, "seal": "plan", "exit": 0,
                                    "files": suite.files(self.root)}), encoding="utf-8")
        self.assertEqual(suite.audit(self.root, {}, {}, "plan")[0], "unknown")
        (self.root / "result.tsv").write_text("status\treason\npass\tOK\n", encoding="utf-8")
        self.assertIn("changed", suite.audit(self.root, {}, {}, "plan")[1])


if __name__ == "__main__":
    unittest.main()
