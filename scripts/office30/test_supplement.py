"""Offline office20 companion tests. No encoders or simulations."""
import json
from pathlib import Path
from types import SimpleNamespace
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import supplement as s  # noqa: E402


def fixture(fps):
    actions = ["idle", "typing", "scrolling", "dragging"]
    body = "".join(f"phase.{i} action={a} frames={4*fps}\n" for i, a in enumerate(actions))
    return (f"world 1\nname tiny\nfps {fps}\nseed 3\nphases 4\n{body}"
            "links 2\nlink.0 at=0 rate_bps=12\nlink.1 at=14112300 rate_bps=33\n").encode()


class Supplement(unittest.TestCase):
    def test_only_final_segment_changes(self):
        for fps in (30, 60):
            old = fixture(fps)
            child = s.render(old, "tiny", fps, "3")
            self.assertEqual(old.split(b"links ")[1], child.split(b"links ")[1])
            self.assertIn(f"name supplement-tiny\nfps {fps}\nseed 3\nphases 5\n".encode(), child)
            phases = [line.split() for line in child.decode().splitlines() if line.startswith("phase.")]
            self.assertEqual([x[1].split("=")[1] for x in phases],
                             ["idle", "typing", "scrolling", "switching", "idle"])
            frames = [int(x[2].split("=")[1]) for x in phases]
            self.assertEqual(frames, [4*fps]*3 + [fps//2, 7*fps//2])
            self.assertEqual(sum(frames), 16*fps)

    def test_reject_changed_parent(self):
        for bad in (fixture(60), fixture(30).replace(b"dragging", b"switching"),
                    fixture(30).replace(b"seed 3", b"seed 4"), fixture(30)+b"phase.4\n"):
            with self.assertRaises(ValueError):
                s.render(bad, "tiny", 30, "3")
        self.assertEqual(len(set(s.IDS) | set(s.IDS.values())), 40)

    def test_no_overwrite_or_stale_inventory(self):
        plan = ([{"name": "tiny"}], {"tiny.world": b"original"}, b"manifest")
        with tempfile.TemporaryDirectory() as temp, patch.object(s, "plan", return_value=plan):
            out = Path(temp)
            self.assertEqual(s.generate(None, None, out), plan[0])
            with self.assertRaises(ValueError):
                s.generate(None, None, out)
            for path in [out/"manifest.csv", out/"worlds/tiny.world", out/"worlds/extra.world"]:
                prior = path.read_bytes() if path.exists() else None
                path.write_bytes(b"tamper")
                with self.assertRaises(ValueError):
                    s.verify(None, None, out)
                if prior:
                    path.write_bytes(prior)

    def test_no_substitute_for_stationary_source(self):
        for fps in (30, 60):
            unit = (1_000_000//fps)*fps
            times = [0, 4*unit, 8*unit, 12*unit, 25*unit//2, 16*unit]
            actions = ["Idle", "Typing", "Scrolling", "Switching", "Idle"]
            tables = dict(paired=[dict(display_phase=0, start_us=times[i], end_us=times[i+1],
                                       action=a) for i, a in enumerate(actions)],
                          switches=[dict(display_phase=i, source_us=times[3], expires_us=times[-1])
                                    for i in range(16)],
                          still=[dict(display_phase=i, startup=False, target_us=times[3], sources=0)
                                 for i in range(16)])
            s.check_timeline(tables, fps)
            for key, field, value in [("switches", "source_us", None), ("still", "sources", 1),
                                      ("still", "startup", True), ("paired", "end_us", times[1]+1)]:
                with patch.dict(tables[key][0], {field: value}), self.assertRaises(ValueError):
                    s.check_timeline(tables, fps)

    def test_startup_never_substitutes_for_tail(self):
        rows = [dict(startup=True, violations="final_source_missing")]
        self.assertEqual(s.post_switch(rows), "insufficient")
        tail = dict(startup=False, violations="", baseline_end_db=32, candidate_end_db=33)
        rows.append(tail)
        self.assertEqual(s.post_switch(rows), "pass")
        tail["baseline_end_db"] = None
        self.assertEqual(s.post_switch(rows), "insufficient")
        tail["violations"] = "final_source_missing"
        self.assertEqual(s.post_switch(rows), "fail")

    def test_shell_trace_requires_exact_run(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            binary, archive, worlds = root/"batch", root/"v1", root/"worlds"
            log = root/"run.log"
            line = f"+ {binary} --temporal --jobs 1 --archive {archive} --out {archive}.csv {worlds}\n"
            log.write_text("inputs verified\n"+line)
            run, raw = s.checked_command(binary, archive, worlds, log, False)
            self.assertEqual(run["log_sha256"], s.n.sha(log))
            self.assertEqual(raw, log.read_bytes())
            with self.assertRaises(ValueError):
                s.checked_command(binary, archive, worlds, log, True)
            for bad in ("", line*2, line.replace("--temporal", ""), line.replace(".csv", ".old.csv"),
                        line.replace("worlds", "other"), line.replace("batch", "another")):
                log.write_text(bad)
                with self.assertRaises(ValueError):
                    s.checked_command(binary, archive, worlds, log, False)

    def test_missing_manifest_binary_or_revision_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            args = SimpleNamespace(**{k: root/k for k in s.RUN_PATHS}, revision="a"*40)
            args.candidate_binary = root/"batch"
            args.baseline_binary.write_bytes(b"wrong")
            with self.assertRaisesRegex(ValueError, "v1 binary"):
                s.run_identity(args, False)
            with patch.object(s, "BASELINE_SHA", s.n.sha(args.baseline_binary)):
                with self.assertRaisesRegex(ValueError, "manifest"):
                    s.run_identity(args, False)
                cfg = dict(schema=1, release=s.n.RELEASE, build=s.n.BUILD, revision="b"*40,
                           state="invalid", suites={}, binary_sha256=s.n.sha(args.baseline_binary))
                (root/"manifest.json").write_text(json.dumps(cfg))
                args.candidate_binary.write_bytes(b"wrong")
                with patch.object(s.n.subprocess, "run", return_value=SimpleNamespace(
                        returncode=0, stdout="commit")):
                    with self.assertRaisesRegex(ValueError, "revision mismatch"):
                        s.run_identity(args, False)
                    args.revision = cfg["revision"]
                    with self.assertRaisesRegex(ValueError, "incomplete candidate"):
                        s.run_identity(args, True)
                    args.candidate_binary.write_bytes(b"modified")
                    with self.assertRaisesRegex(ValueError, "SHA256 mismatch"):
                        s.run_identity(args, True)
                args.revision = ""
                with self.assertRaisesRegex(ValueError, "revision"):
                    s.run_identity(args, False)

    def test_recomputed_gate_not_edited_csv(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            paths = {k: str(root/k) for k in s.RUN_PATHS}
            paths["candidate_binary"] = str(root/"batch")
            evidence = json.dumps(dict(run=dict(paths=paths)))
            rows = [dict(parent_hash=k, world_hash=v, gate="fail") for k, v in s.IDS.items()]

            def replay(args, complete):
                self.assertTrue(complete)
                args.report.mkdir()
                (args.report/"evidence.json").write_text(evidence)
                s.n.write(args.report/"companions.csv", rows)

            out = root/"report"
            replay(SimpleNamespace(report=out), True)
            with patch.object(s, "report", side_effect=replay):
                gates = s.validate_report(out, root, "a"*40)
                self.assertEqual(gates, dict.fromkeys(s.IDS, "fail"))
                with self.assertRaisesRegex(ValueError, "different candidate"):
                    s.validate_report(out, root/"other", "a"*40)
                moved = root/"new"
                remap = {"out": str(moved/"inputs")}
                self.assertEqual(s.validate_report(out, moved, "a"*40, remap), gates)
                s.n.write(out/"companions.csv", [dict(r, gate="pass") for r in rows])
                with self.assertRaisesRegex(ValueError, "changed supplement"):
                    s.validate_report(out, moved, "a"*40, remap)
                with self.assertRaisesRegex(ValueError, "changed supplement"):
                    s.validate_report(out, root, "a"*40)
                s.n.write(out/"companions.csv", rows)
                (out/"evidence.json").write_text(evidence+" ")
                with self.assertRaisesRegex(ValueError, "changed supplement"):
                    s.validate_report(out, root, "a"*40)

    def test_relocated_run_preserves_original_identity_and_commands(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            old, moved = root/"old", root/"restored"
            old.mkdir()
            args = SimpleNamespace(**{k: old/k for k in s.RUN_PATHS}, revision="b"*40)
            args.candidate_binary = old/"batch"
            args.candidate_binary.write_bytes(b"candidate")
            args.baseline_binary.write_bytes(b"baseline")
            cfg = dict(schema=1, release=s.n.RELEASE, build=s.n.BUILD, revision=args.revision,
                       state="complete", suites=dict.fromkeys(s.n.COUNTS),
                       binary_sha256=s.n.sha(args.candidate_binary))
            (old/"manifest.json").write_text(json.dumps(cfg))
            args.out.mkdir()
            (args.out/"manifest.csv").write_text("inputs")
            for side in ("baseline", "candidate"):
                flags = "--temporal" if side == "baseline" else "--temporal --office30"
                binary = getattr(args, side+"_binary")
                archive = getattr(args, side)
                getattr(args, side+"_log").write_text(
                    f"+ {binary} {flags} --jobs 1 --archive {archive} "
                    f"--out {archive}.csv {args.out}/worlds\n")
            with patch.object(s, "BASELINE_SHA", s.n.sha(args.baseline_binary)), patch.object(
                    s.n.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="commit")) as cmd:
                original, logs = s.run_identity(args, True)
                old.rename(moved)
                mapping = {k: moved/k for k in s.RUN_PATHS if k != "candidate_binary"}
                local = s.replay_paths(original["paths"], moved, mapping)
                replay = SimpleNamespace(**local, recorded_paths=original["paths"], revision=args.revision)
                self.assertEqual(s.run_identity(replay, True), (original, logs))
                self.assertTrue(all(c.args[0] == ["git", "cat-file", "-t", args.revision]
                                    for c in cmd.call_args_list))
                replay.baseline_log.write_bytes(logs["baseline"].replace(b"/old/", b"/restored/"))
                with self.assertRaisesRegex(ValueError, "unexpected batch command"):
                    s.run_identity(replay, True)
                replay.baseline_log.write_bytes(logs["baseline"])
                replay.candidate_binary.write_bytes(b"wrong")
                with self.assertRaisesRegex(ValueError, "SHA256 mismatch"):
                    s.run_identity(replay, True)

    def test_partial_remap_never_replaces_candidate_identity(self):
        root = Path.cwd()
        paths = {k: str(root/"old"/k) for k in s.RUN_PATHS}
        moved = s.replay_paths(paths, root, {"baseline_log": root/"copy.log"})
        self.assertEqual(moved["candidate_binary"], root/"batch")
        self.assertEqual(moved["baseline_log"], root/"copy.log")
        self.assertEqual(moved["candidate_log"], Path(paths["candidate_log"]))
        for bad in ({"bad": str(root)}, {"candidate": "relative"}, {"candidate_log": ""},
                    {"candidate_binary": str(root/"other"/"batch")}):
            with self.assertRaises(ValueError):
                s.replay_paths(paths, root, bad)

    def test_reject_wrong_archive_and_mode(self):
        key = "0da88b1973bd683b"
        rows = [dict(world_hash=key, seed="1", name="test")]
        meta = dict(name="test", seed="1", rng_layout="1", source_hash=key)
        with tempfile.TemporaryDirectory() as temp, patch.object(s.n.strict, "load_strict",
                                                                 return_value={key: meta}):
            root = Path(temp)/"candidate"
            root.with_suffix(".csv").write_text("batch")
            folder = root/key
            folder.mkdir(parents=True)
            for file in s.n.REQUIRED_FILES:
                (folder/file).write_text(file.removesuffix(".txt")+"=1\n")
            _, hashes = s.validate_archive(root, rows, True, recorded_root=Path("/old/r2"))
            self.assertEqual(hashes["r2.csv"], s.n.sha(root.with_suffix(".csv")))
            self.assertNotIn("candidate.csv", hashes)
            with self.assertRaises(ValueError):
                s.validate_archive(root, rows, False)
            with patch.dict(meta, source_hash="other"), self.assertRaises(ValueError):
                s.validate_archive(root, rows, True)
            (folder/"office30.txt").write_text("office30=0")
            with self.assertRaises(ValueError):
                s.validate_archive(root, rows, True)
            (root/"unexpected").mkdir()
            with self.assertRaises(ValueError):
                s.validate_archive(root, rows, True)


if __name__ == "__main__":
    unittest.main()
