"""Offline tests for the 98a4470 network gate. No production or simulation runs."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import networks as n  # noqa: E402
import run_networks as runner  # noqa: E402


class NetworkGate(unittest.TestCase):
    def test_forward_outage_clips_repeats_and_unions_zero_intervals(self):
        lines = ["seg_routes 0", "seg.a.fwd capacity=trace:repeat:3@0,2@50",
                 "seg.b.fwd capacity=trace:repeat:2@30,2@0,1@1",
                 "seg.a.rev capacity=trace:repeat:10@0"]
        self.assertEqual(n.forward_outage(lines, 7), dict(trace_zero_us=6,
                         trace_zero_longest_us=4, trace_zero_all=False))
        self.assertEqual(n.forward_outage(lines[1:], 7), {})
        self.assertTrue(n.forward_outage(["seg_routes 0", "seg.b.fwd capacity=trace:repeat:4@0"], 7)
                        ["trace_zero_all"])

    def test_release_scope(self):
        self.assertEqual(sum(map(sum, (g.values() for g in n.COUNTS.values()))), 258)
        self.assertEqual(n.access("trace-ucc-car"), "ucc4g")
        self.assertEqual(n.access("trace-5gophers"), "5gophers")
        self.assertEqual(n.access("trace-lumos5g"), "lumos5g")
        self.assertEqual(n.access("trace-ms"), "ms-access")
        self.assertEqual(n.access("domestic"), "synthetic-access")

    def test_missing_extra_and_failed_never_pass(self):
        def status(rows, error=""):
            return n.group_result("pop94", "ucc4g", 2, rows, error)["gate"]
        ok = dict(gate="pass")
        self.assertEqual(status([ok, ok]), "pass")
        self.assertEqual(status([ok]), "invalid")
        self.assertEqual(status([ok, ok, ok]), "invalid")
        self.assertEqual(status([ok, ok], "batch mismatch"), "invalid")
        for state in ("invalid", "fail", "insufficient"):
            self.assertEqual(status([ok, dict(gate=state)]), state)

    def test_no_candidates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            args = n.SimpleNamespace(out=root/"out", candidate=root/"empty", published=root)
            with patch.object(n, "release"), patch.object(n, "inventory", return_value={}):
                self.assertEqual(n.run(args), 1)
            rows = list(n.compare.read(args.out/"groups.csv"))
            self.assertEqual(len(rows), 9)
            self.assertTrue(all(r["gate"] == "invalid" for r in rows))

    def test_marker_and_batch_consistency(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/"a"
            path.mkdir()
            row = dict(value="1")
            with patch.object(n.strict, "load_strict", return_value={"a": row}):
                with self.assertRaises(OSError):
                    n.verify_candidate(path, row)
                for marker in ("temporal", "office30"):
                    (path/(marker+".txt")).write_text(marker+"=1\n")
                n.verify_candidate(path, row)
                with self.assertRaises(ValueError):
                    n.verify_candidate(path, dict(value="2"))
                (path/"virtual-decode.txt").touch()
                with self.assertRaises(ValueError):
                    n.verify_candidate(path, row)

    def test_category_placement(self):
        self.assertEqual(n.category("motion.steady_gap_gt_3_refreshes"), "steady")
        self.assertEqual(n.category("motion.luma_p10_db"), "dynamic_quality")
        self.assertEqual(n.category("motion.gap_p95_ms"), "motion")
        self.assertEqual(n.category("paired.no_common_source"), "same_source")
        self.assertEqual(n.category("still.end_db"), "static")
        self.assertEqual(n.category("switches.target_unknown"), "switch")

    def test_frozen_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp)/"SHA256SUMS").write_text("unrelated release")
            with self.assertRaises(ValueError):
                n.release(Path(tmp))

    def test_evidence_absence_and_original_gates(self):
        metrics = n.defaultdict(lambda: 1)
        tables = dict(motion=[dict(candidate_steady_window_us=1, candidate_gap_p95_ms=33,
                                   baseline_luma_p10_db=30, candidate_luma_p10_db=30)],
                      paired=[dict(action="Scrolling", common=1, delta_p10_db=0, below_minus3=0)],
                      typing=[dict(sources=2)], switches=[], still=[dict(startup=1)])
        with patch.object(n.compare, "metrics", return_value=metrics):
            result = n.evaluate(tables, {}, [])
            self.assertEqual(result["gate"], "insufficient")
            self.assertEqual(result["insufficient"], "static|switch")
            tables["switches"].append(dict(source_us=12))
            tables["still"].append(dict(startup=0, baseline_end_db=42, candidate_end_db=42))
            self.assertEqual(n.evaluate(tables, {}, [])["gate"], "pass")
            self.assertEqual(n.evaluate(tables, {}, ["regression"])["gate"], "fail")
            self.assertEqual(n.evaluate(tables, {"typing.final_missing": 1}, [])["gate"], "fail")
            tables["paired"][0]["common"] = 0
            self.assertEqual(n.evaluate(tables, {}, [])["same_source"], "insufficient")


class CombinedGate(unittest.TestCase):
    def setUp(self):
        passed = dict.fromkeys(n.GATES, "pass")
        self.parent = dict(passed, suite="office20", world="parent", group="mmsys24-office",
                           insufficient="static|switch", gate="insufficient",
                           static="insufficient", switch="insufficient")
        self.child = dict(passed, parent_hash="parent", world_hash="companion", group="mmsys24-office",
                          gate="pass", post_switch_static="pass")

    def test_only_missing_static_and_switch_filled(self):
        result = n.merge_case(self.parent, self.child)
        self.assertEqual(result["gate"], "pass")
        self.assertEqual(self.parent["gate"], "insufficient")
        self.assertEqual(self.parent["switch"], "insufficient")
        self.assertEqual(result["supplemented"], "switch|static")
        self.parent.update(insufficient="motion|static|switch", motion="insufficient")
        self.assertEqual(n.merge_case(self.parent, self.child)["gate"], "insufficient")

    def test_failure_on_either_side_blocks(self):
        for key in ("strict", "steady", "typing", "static", "switch", "same_source"):
            for row in (self.child, self.parent):
                with self.subTest(field=key, row=row["gate"]), patch.dict(row, {key: "fail", "gate": "fail"}):
                    self.assertEqual(n.merge_case(self.parent, self.child)["gate"], "fail")
        self.child["post_switch_static"] = "insufficient"
        self.assertEqual(n.merge_case(self.parent, self.child)["gate"], "insufficient")

    def test_never_substitute_other_parent_or_group(self):
        for field in ("parent_hash", "group"):
            with self.assertRaises(ValueError):
                n.merge_case(self.parent, dict(self.child, **{field: "other"}))
        with self.assertRaises(ValueError):
            n.merge_case(dict(self.parent, suite="ms144"), self.child)

    def test_missing_supplements_block_combination(self):
        import supplement
        args = n.SimpleNamespace(published=None, inputs=None, supplement_root=None)
        with patch.object(supplement, "verify", return_value=[self.child]):
            with self.assertRaisesRegex(ValueError, "20 distinct"):
                n.combined(args, {"revision": "a"*40}, [self.parent], [])

    def test_all_twenty_reverified_then_bound_to_candidate(self):
        import supplement
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            args = n.SimpleNamespace(out=root, candidate=root, supplement_report=root,
                                     published=None, inputs=None, supplement_root=None)
            (root/"evidence.json").write_text("{}")
            (root/"manifest.json").write_text("{}")
            identity = {"revision": "b"*40, "manifest_sha256": n.sha(root/"manifest.json")}
            parents, children, groups = [], [], []
            for group, count in n.COUNTS["office20"].items():
                groups.append(dict(suite="office20", group=group, expected=count, gate="insufficient"))
                for i in range(count):
                    key = group+str(i)
                    parents.append(dict(self.parent, group=group, world=key))
                    children.append(dict(self.child, group=group, parent_hash=key, world_hash="c"+key))
            plan = [{k: r[k] for k in ("parent_hash", "world_hash", "group")} for r in children]
            n.write(root/"companions.csv", children)
            with (patch.object(supplement, "verify", return_value=plan),
                  patch.object(supplement, "validate_report",
                               return_value={r["world"]: "pass" for r in parents}) as check):
                self.assertEqual(n.combined(args, identity, parents, groups)["combined_gate"], "blocked")
                check.assert_called_once_with(root, root, identity["revision"])
                args.supplement_paths = root/"paths.json"
                args.supplement_paths.write_text('{"candidate": "."}')
                with patch.object(n, "COUNTS", {"office20": n.COUNTS["office20"]}):
                    full = n.combined(args, identity, parents, groups)
                    self.assertEqual(full["combined_gate"], "pass")
                    check.assert_called_with(root, root, identity["revision"], run_paths={"candidate": str(root)})
                self.assertTrue(all(r["gate"] == "insufficient" for r in parents))
                children[1]["gate"] = "fail"
                children[1]["typing"] = "fail"
                n.write(root/"companions.csv", children)
                with self.assertRaisesRegex(ValueError, "unexpected supplement result"):
                    n.combined(args, identity, parents, groups)
                check.return_value[children[1]["parent_hash"]] = "fail"
                result = n.combined(args, identity, parents, groups)
                self.assertEqual(result["combined_gate"], "blocked")
                group = result["combined_groups"][0]
                self.assertEqual(group["original_typing_fail"], 0)
                self.assertEqual(group["supplement_typing_fail"], 1)
                self.assertEqual(group["original_static_insufficient"], 16)
                self.assertEqual(group["supplement_static_pass"], 16)
                (root/"manifest.json").write_text("modified")
                with self.assertRaisesRegex(ValueError, "evidence changed"):
                    n.combined(args, identity, parents, groups)

    def test_reject_invalid_local_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp)/"paths.json"
            for invalid in ('[]', '{}', '{"unknown":"."}', '{"candidate_log":"."}',
                            '{"inputs":"missing"}', '{"inputs":"", "inputs":"."}', '{"inputs":1}'):
                file.write_text(invalid)
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    n.replacement_paths(file)

    def test_missing_child_evidence_never_credited(self):
        self.child["insufficient"] = "switch"
        result = n.merge_case(self.parent, self.child)
        self.assertEqual(result["gate"], "insufficient")
        self.assertEqual(result["switch"], "insufficient")


class ManifestTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root/"batch").write_bytes(b"test binary")
        self.args = n.SimpleNamespace(candidate=self.root, repo=self.root, revision="b"*40)
        self.manifest = dict(schema=1, revision=self.args.revision, release=n.RELEASE,
                             build=n.BUILD, binary_sha256=n.sha(self.root/"batch"),
                             suites=dict.fromkeys(n.COUNTS), state="complete")

    def test_candidate_identity_and_missing_group(self):
        with patch.object(n.subprocess, "run", return_value=n.SimpleNamespace(
                returncode=0, stdout="commit")):
            n.validate_identity(self.args, self.manifest)
            for key, value in [("state", "invalid"), ("suites", {"ms144": {}}),
                               ("revision", "short"), ("revision", "c"*40), ("build", []),
                               ("binary_sha256", "0"*64)]:
                with self.subTest(key=key), self.assertRaises(ValueError):
                    n.validate_identity(self.args, dict(self.manifest, **{key: value}))
            (self.root/"batch").write_bytes(b"changed")
            with self.assertRaises(ValueError):
                n.validate_identity(self.args, self.manifest)

    def test_suite_inventory_binds_batch_and_arguments(self):
        folder = self.root/"ms144"/"a"
        folder.mkdir(parents=True)
        for name in n.REQUIRED_FILES:
            (folder/name).write_bytes(b"data")
        (self.root/"ms144.log").touch()
        batch = self.root/"ms144.csv"
        batch.write_text("header")
        path = self.root/"worlds/ms144/a.world"
        path.parent.mkdir(parents=True)
        path.write_bytes(b"world")
        inputs = {"a.world": (path, n.sha(path))}
        expected = {"a": "ms144"}
        files = n.candidate_files(self.root, "ms144", expected, inputs)
        entry = dict(files=files, jobs=2, argv=n.command("ms144", 2), exit=0)
        def verify(record):
            n.validate_suite(self.root, "ms144", record, expected, inputs)
        verify(entry)
        for field, value in [("jobs", 3), ("argv", []), ("exit", 1)]:
            with self.assertRaises(ValueError):
                verify(dict(entry, **{field: value}))
        for file in [batch, folder/"frames.csv", path]:
            old = file.read_bytes()
            file.write_bytes(b"tamper")
            with self.assertRaises(ValueError):
                verify(entry)
            file.write_bytes(old)
        (folder/"network.csv.gz").unlink()
        with self.assertRaises(ValueError):
            verify(entry)

    def test_dirty_source_denied(self):
        with patch.object(runner.subprocess, "check_output", side_effect=["a"*40, " M crates/source"]):
            with self.assertRaises(ValueError):
                runner.head(self.root)

    def test_publication_checks_all_targets_before_first_move(self):
        stage = self.root/"stage"
        for name in ("worlds/ms144", "ms144"):
            (stage/name).mkdir(parents=True)
        for name in ("ms144.csv", "ms144.log"):
            (stage/name).touch()
        for conflict in ("ms144.log", "ms144.csv", "ms144", "worlds"):
            target = self.root/conflict
            target.symlink_to(self.root/"missing")
            with self.assertRaises(ValueError):
                runner.publish(self.root, stage, "ms144")
            self.assertTrue((stage/"worlds/ms144").is_dir())
            self.assertFalse((self.root/"worlds/ms144").exists())
            target.unlink()
        (self.root/"ms144.csv").write_text("preserve")
        with self.assertRaises(ValueError):
            runner.publish(self.root, stage, "ms144")
        self.assertEqual((self.root/"ms144.csv").read_text(), "preserve")
        self.assertFalse((self.root/"worlds/ms144").exists())

    def test_runner_resume_uses_one_compilation_and_seals_last(self):
        # This double only writes tiny fixtures. No child processes are launched.
        def child(argv, **kwargs):
            if argv == n.BUILD:
                binary = Path(kwargs["env"]["CARGO_TARGET_DIR"])/"release/examples/batch"
                binary.parent.mkdir(parents=True)
                binary.write_bytes(b"test")
                return
            stage = kwargs["cwd"]
            suite = argv[argv.index("--archive")+1]
            (stage/suite).mkdir()
            (stage/(suite+".csv")).touch()

        self.args.candidate = self.root/"resume"
        self.args.jobs = 1
        self.args.published = self.root
        with (patch.object(runner, "head", return_value="c"*40),
              patch.object(n, "release"), patch.object(n, "inventory", return_value={}),
              patch.object(n, "validate_identity"), patch.object(n.strict, "load_strict", return_value={}),
              patch.object(n.subprocess, "run", side_effect=child) as calls):
            for i, name in enumerate(("ms144", "pop94", "office20"), 1):
                self.args.suite = name
                runner.execute(self.args)
                manifest = n.json.loads((self.args.candidate/"manifest.json").read_text())
                self.assertEqual(manifest["state"], "complete" if i == 3 else "invalid")
                self.assertEqual(len(manifest["suites"]), i)
            self.assertEqual(calls.call_count, 4)

    def test_repeat_popup_requires_two_traces(self):
        path = self.root/"case.world"
        path.write_text("fps 30\nphase.0 action=idle frames=1\n"
                        "phase.1 action=switching frames=1\nphase.2 action=switching frames=2\n")
        trace = n.SimpleNamespace(phases=[("Idle", 0, 33333), ("Switching", 33333, 66666),
                                           ("Switching", 66666, 133332)], changes=[0, 33333])
        ops = {33333: ["true"], 66666: ["false"], 99999: ["false"]}
        self.assertEqual(n.unchanged_switches(path, trace, trace, [ops, ops]), {3})
        for alt in ({}, {**ops, 66666: ["true"]}, {**ops, 33333: ["false"]}):
            self.assertFalse(n.unchanged_switches(path, trace, trace, [ops, alt]))
        trace.changes = [0]
        self.assertFalse(n.unchanged_switches(path, trace, trace, [ops, ops]))

    def test_video_never_combined_with_motion(self):
        trace = n.compare.Trace({}, [0, 100000], [("Video", 0, 100000),
                                ("Scrolling", 100000, 200000)], {0, 100000},
                                [(0, 0, 1, 40), (100000, 100000, 2, 38)])
        self.assertEqual(n.video(trace)["video_mean_new_fps"], 10)
        self.assertEqual(n.video(trace)["video_mean_luma_p10_db"], 40)


if __name__ == "__main__":
    unittest.main()
