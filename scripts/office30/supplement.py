"""Generate and compare separate office20 switch and still companions.

Use --published RELEASE --inputs INPUTS --out NEW_DIR. Pass NEW_DIR/worlds
to v1 batch (--temporal) and candidate batch (--temporal --office30) separately.
Add --verify to check inputs, or --baseline ARCHIVE --candidate ARCHIVE
--report NEW_REPORT to compare. Provide --revision COMMIT, --baseline-binary,
--candidate-binary (the official network run's batch), --baseline-log and
--candidate-log (shell -x, absolute arguments). Both --out CSV files must
be adjacent to their archives. An unfinished network run is diagnostic only.
"""
import argparse
import csv
import hashlib
import io
import json
import os
import shlex
from collections import Counter, defaultdict
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import networks as n  # noqa: E402

# Frozen parent -> companion. Each value is BLAKE3(file bytes)[:8].hex(),
# checked again by batch World::load on hash-named files. No Python BLAKE3
# package is needed to reproduce the fixed release inputs.
IDS = dict(line.split() for line in """a7163e558bb2b216 0da88b1973bd683b
e1a816928e63f8f6 3dcc2724bf4b6bd9
d0555a4ab13b0042 6b6a4e56a451d339
8b3ce98dc035bb97 2f5b2a8635265a23
02fa6261dea2f3d9 ff18c157b8cf146e
0ab7b9c1e75c6786 e33208f55290bc10
5d7e89a542cf0a08 c64cb6323690140b
c9669b5a65f32183 c70e812a7947af8a
63235cbe2083976a 3a447428707edd05
067ece4bc454468d 17e50a288350e5e2
3da0c6d8faa4c794 b2da7976287ada38
6c47bdf370ab954c 4b02b6cc8d8e2569
6be577cc727905f9 ddab84dd6948a6e0
9e2737b60e382f3f 24431f86780a359c
41562da2981a9254 5eb2ff291a8feac7
9f1ae90d18cb95e0 45dbea0297623628
1b24536846cf6ec3 51dcbc3c21732357
dd0aa237edfad7ea 20ec94f618bafae5
e6464f5dfc79c632 023362351f0166e1
34aa69d43bc28bc8 68acbdd7b7469b69""".splitlines())


def render(data, name, fps, seed):
    n.require(fps in (30, 60), "unexpected source fps")
    lines = data.decode("ascii").splitlines(keepends=True)
    original = ["phases 4\n"] + [f"phase.{i} action={action} frames={4*fps}\n"
                                for i, action in enumerate(("idle", "typing", "scrolling", "dragging"))]
    n.require([s for s in lines if s.startswith("phase")] == original, "unexpected actions")
    for field in (f"name {name}", f"fps {fps}", f"seed {seed}"):
        n.require(lines.count(field+"\n") == 1, f"unexpected {field}")
    lines[lines.index(f"name {name}\n")] = f"name supplement-{name}\n"
    lines[lines.index(original[0])] = "phases 5\n"
    lines[lines.index(original[-1])] = (f"phase.3 action=switching frames={fps//2}\n"
                                        f"phase.4 action=idle frames={7*fps//2}\n")
    return "".join(lines).encode("ascii")


def plan(published, inputs):
    n.release(published)
    runs = [r for r in n.compare.read(published/"logs/office20.runs.csv") if r["version"] == "v1"]
    parents = {r["name"]: r["world_hash"] for r in runs}
    n.require(len(parents) == len(runs) == len(set(IDS.values())) == 20
              and set(parents.values()) == IDS.keys() and not IDS.keys() & set(IDS.values()),
              "unexpected frozen office20 inventory")
    hashes = n.hashes(published/"inputs/worlds.sha256")
    rows, files = [], {}
    for r in n.compare.read(published/"inputs/office20.csv"):
        name, fps, seed = r["name"], int(r["source_fps"]), r["seed"]
        parent = parents[name]
        key = IDS[parent]
        path = "mmsys/office/"+r["file"]
        data = (inputs/path).read_bytes()
        n.require(hashlib.sha256(data).hexdigest() == hashes[path], f"{path}: changed input")
        child = render(data, name, fps, seed)
        files[key+".world"] = child
        group = {"mmsys24": "mmsys24-office", "synthetic-mix": "mixed-office"}[r["source"]]
        rows.append(dict(parent_hash=parent, world_hash=key, name="supplement-"+name, group=group,
                         source_fps=str(fps), seed=seed, frames=str(16*fps), source_sha256=hashes[path],
                         sha256=hashlib.sha256(child).hexdigest()))
    n.require(len(files) == len(rows) == 20 and
              Counter(r["group"] for r in rows) == n.COUNTS["office20"], "incomplete office20")
    buf = io.StringIO()
    writer = csv.DictWriter(buf, rows[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    manifest = buf.getvalue().encode("utf-8")
    n.require(hashlib.sha256(manifest).hexdigest() ==
              "eb6b70da07ed0b1e0c30e370935dd67977086bad27248d6927b36ce58d27563b",
              "generated inputs differ from pinned companion set")
    return rows, files, manifest


def generate(published, inputs, out):
    rows, files, manifest = plan(published, inputs)
    out.mkdir(parents=True, exist_ok=True)
    n.require(not out.is_symlink() and not any(out.iterdir()), "use a new empty input directory")
    (out/"worlds").mkdir()
    for name, data in files.items():
        with (out/"worlds"/name).open("xb") as f:
            f.write(data)
    with (out/"manifest.csv").open("xb") as f:
        f.write(manifest)
    return verify(published, inputs, out)


def verify(published, inputs, out):
    rows, files, manifest = plan(published, inputs)
    worlds = out/"worlds"
    n.require(not out.is_symlink() and not worlds.is_symlink()
              and {p.name for p in worlds.iterdir()} == files.keys(), "world inventory mismatch")
    for path, data in [(out/"manifest.csv", manifest), *((worlds/k, v) for k, v in files.items())]:
        n.require(not path.is_symlink() and path.is_file() and path.read_bytes() == data,
                  f"changed supplement: {path}")
    return rows


def validate_archive(root, rows, candidate, *, recorded_root=None):
    summary = root.with_name(root.name+".csv")
    n.require(not summary.is_symlink() and not root.is_symlink(), "expected a batch archive")
    results = n.strict.load_strict(summary)
    keys = {r["world_hash"] for r in rows}
    n.require(results.keys() == keys == {p.name for p in root.iterdir()}, "batch coverage mismatch")
    # Preserve the original digest key even when the local archive is renamed.
    digests = {(recorded_root or root).name+".csv": n.sha(summary)}
    for row in rows:
        key = row["world_hash"]
        folder, meta = root/key, results[key]
        files = {p.name for p in folder.iterdir()}
        markers = {"temporal.txt", "office30.txt"}
        n.require(not folder.is_symlink() and n.REQUIRED_FILES - markers <= files
                  and "virtual-decode.txt" not in files, f"{key}: incomplete archive or wrong decoder")
        for f in folder.iterdir():
            n.require(f.is_file() and not f.is_symlink(), f"{f}: expected regular log")
            digests[key+"/"+f.name] = n.sha(f)
        n.require(meta["name"] == row["name"] and meta["seed"] == row["seed"]
                  and meta["source_hash"] == key and meta["rng_layout"] == "1",
                  f"{key}: unexpected batch identity")
        if candidate:
            n.verify_candidate(folder, meta)
        else:
            # 98a4470 does not emit either policy marker. This is an offline
            # comparison and cannot attest the v1 command from logs alone.
            n.require(not files & markers and n.strict.load_strict(folder/"result.csv") == {key: meta},
                      f"{key}: expected v1 archive matching batch CSV")
    return results, digests


def check_timeline(tables, fps):
    # batch truncates each source period to a whole number of microseconds.
    second = fps * (1_000_000 // fps)
    expected = [("Idle", 0, 4*second), ("Typing", 4*second, 8*second),
                ("Scrolling", 8*second, 12*second), ("Switching", 12*second, 25*second//2),
                ("Idle", 25*second//2, 16*second)]
    actual = [(r["action"], r["start_us"], r["end_us"])
              for r in tables["paired"] if r["display_phase"] == 0]
    n.require(actual == expected, "unexpected action timeline")
    switches = tables["switches"]
    still = [r for r in tables["still"] if not r["startup"]]
    for records in (switches, still):
        n.require(sorted(r["display_phase"] for r in records) == list(range(16)),
                  "expected one switch and one post-switch still per display phase")
    n.require(all(r["source_us"] == 12*second and r["expires_us"] == 16*second for r in switches)
              and all(r["target_us"] == 12*second and not r["sources"] for r in still),
              "wrong switch source or nonstationary tail")


def post_switch(stills):
    """Distinguish the post-switch tail from the all-idle static gate."""
    tail = [r for r in stills if not r["startup"]]
    if any(r["violations"] for r in tail):
        return "fail"
    if not tail or any(r[side+"_end_db"] is None for r in tail for side in n.compare.SIDES):
        return "insufficient"
    return "pass"


BASELINE_SHA = "8523d1267376003a0a77dca345afd9f716b5df8120178eb374944d3238b048fc"
BASELINE_REV = "98a4470c342ea6c07c428c08ea153a5b886dea65"
RUN_PATHS = ("published", "inputs", "out", "baseline", "candidate", "baseline_binary",
             "candidate_binary", "baseline_log", "candidate_log")


def checked_command(binary, archive, worlds, trace, candidate):
    n.require(trace.is_file() and not trace.is_symlink(), "expected a shell -x log")
    raw = trace.read_bytes()
    commands = [shlex.split(line[2:]) for line in raw.decode("utf-8").splitlines()
                if line.startswith("+ ")]
    flags = ["--temporal", "--office30"] if candidate else ["--temporal"]
    expected = [os.path.abspath(binary), *flags, "--jobs", "1", "--archive", os.path.abspath(archive),
                "--out", os.path.abspath(archive)+".csv", os.path.abspath(worlds)]
    n.require(commands == [expected], f"{trace}: missing or unexpected batch command")
    return dict(argv=expected, log_sha256=hashlib.sha256(raw).hexdigest()), raw


def run_identity(args, complete):
    n.require(all(getattr(args, k, None) for k in RUN_PATHS) and args.revision,
              "report requires both binaries, shell -x logs, archives and --revision")
    # A replay binds the trace to the original argv. Only the local paths in
    # args are used for I/O. Neither the recorded binaries nor argv are run.
    paths = getattr(args, "recorded_paths", None)
    if paths is None:
        paths = {k: os.path.abspath(getattr(args, k)) for k in RUN_PATHS}
    base, binary = args.baseline_binary, args.candidate_binary
    n.require(base.is_file() and not base.is_symlink() and n.sha(base) == BASELINE_SHA,
              "unexpected v1 binary")
    manifest = binary.parent/"manifest.json"
    n.require(binary.name == "batch" and manifest.is_file() and not manifest.is_symlink(),
              "expected official candidate batch and manifest")
    raw = manifest.read_bytes()
    config = json.loads(raw)
    ready = isinstance(config, dict) and config.get("state") == "complete"
    n.validate_identity(SimpleNamespace(candidate=binary.parent, revision=args.revision,
                                        repo=Path(__file__).resolve().parents[2], binary=binary),
                        config, complete=complete or ready)
    commands, logs = {}, {}
    for side in ("baseline", "candidate"):
        commands[side], logs[side] = checked_command(
            Path(paths[side+"_binary"]), Path(paths[side]), Path(paths["out"])/"worlds",
            getattr(args, side+"_log"), side == "candidate")
    commands["baseline"].update(revision=BASELINE_REV, binary_sha256=BASELINE_SHA)
    commands["candidate"].update(revision=args.revision, binary_sha256=config["binary_sha256"],
                                 manifest_sha256=hashlib.sha256(raw).hexdigest())
    return dict(schema=1, paths=paths, commands=commands, complete=ready,
                inputs_sha256=n.sha(args.out/"manifest.csv")), logs


def report(args, *, complete=False):
    run, logs = run_identity(args, complete)
    baseline, candidate, out = args.baseline, args.candidate, args.report
    rows = verify(args.published, args.inputs, args.out)
    before, left = validate_archive(baseline, rows, False, recorded_root=Path(run["paths"]["baseline"]))
    after, right = validate_archive(candidate, rows, True, recorded_root=Path(run["paths"]["candidate"]))
    cases, details = [], defaultdict(list)
    with TemporaryDirectory() as scratch:
        for row in rows:
            key = row["world_hash"]
            tables, failures = n.pair(baseline/key, candidate/key, Path(scratch))
            check_timeline(tables, int(row["source_fps"]))
            strict = list(n.strict.regressions({key: before[key]}, {key: after[key]}))
            cases.append(dict(**row, **n.evaluate(tables, failures, strict),
                              post_switch_static=post_switch(tables["still"]),
                              strict_details=json.dumps(strict, ensure_ascii=False)))
            for table, records in tables.items():
                details[table].extend(dict(parent_hash=row["parent_hash"], **r) for r in records)
    if not run["complete"]:
        for case in cases:
            case["diagnostic_gate"], case["gate"] = case["gate"], "invalid"
    groups = [n.group_result("supplement", group, count, [r for r in cases if r["group"] == group])
              for group, count in n.COUNTS["office20"].items()]
    total = n.group_result("supplement", "all", 20, cases)
    for summary in groups + [total]:
        selected = [r for r in cases if summary["group"] in ("all", r["group"])]
        for status in ("pass", "fail", "insufficient"):
            summary["post_switch_static_"+status] = sum(r["post_switch_static"] == status for r in selected)
    out.mkdir(parents=True, exist_ok=True)
    n.require(not out.is_symlink() and not any(out.iterdir()), "use an empty separate report directory")
    n.write(out/"companions.csv", cases)
    n.write(out/"groups.csv", groups + [total])
    for table, records in details.items():
        n.write(out/(table+".csv"), records)
    for side, raw in logs.items():
        (out/(side+".log")).write_bytes(raw)
    evidence = dict(release=n.RELEASE, run=run, baseline=left, candidate=right)
    (out/"evidence.json").write_text(json.dumps(evidence, sort_keys=True, indent=2)+"\n")
    lines = ["# office20 切窗与停手补测", "",
             "每场保留原网络与前 12 秒动作，末 4 秒改为切窗 0.5 秒、静止 3.5 秒。"
             "原 20 场拖动与其他正式结果保持独立。按 companions.csv 的 parent_hash 关联，"
             "不将补测计入原场通过数。", "",
             "同一批输出按 60 Hz 的 16 个显示相位投影。static 检查全部静止段，"
             "post_switch_static 单列切窗后 3.5 秒的结果。"
             "完整门禁还包含滚动稳态、打字、画质和严格逐项回归。"
             "旧版归档不记录 temporal 开关，两版运行命令见 baseline.log 与 candidate.log。", "",
             f"基线 `{BASELINE_REV}`，候选 `{args.revision}`。", "",
             "正式清单齐全。" if run["complete"] else "**仅供诊断。正式候选清单未完成，不能用于验收。**", "",
             "| 指标 | 通过 | 失败 | 缺证据 |", "|---|---:|---:|---:|"]
    for key in (*n.GATES, "post_switch_static"):
        lines.append(f"| {key} | {total[key+'_pass']} | {total[key+'_fail']} | {total[key+'_insufficient']} |")
    lines += ["", f"完整门禁 {total['gate']}，共 {total['passed']}/20 场通过。缺证据与失败可重叠。"]
    (out/"summary.md").write_text("\n".join(lines)+"\n", encoding="utf-8")
    return int(total["gate"] != "pass")


def replay_paths(recorded, candidate_root, run_paths):
    """Resolve local inputs without altering the recorded run or its signatures."""
    n.require(isinstance(recorded, dict) and recorded.keys() == set(RUN_PATHS)
              and all(isinstance(v, str) and Path(v).is_absolute() for v in recorded.values()),
              "invalid recorded run paths")
    local = {k: Path(v) for k, v in recorded.items()}
    binary = Path(os.path.abspath(candidate_root))/"batch"
    if run_paths is not None:
        n.require(isinstance(run_paths, dict) and run_paths.keys() <= set(RUN_PATHS)
                  and all(isinstance(v, (str, Path)) and Path(v).is_absolute()
                          for v in run_paths.values()), "invalid local run paths")
        local["candidate_binary"] = binary
        local.update({k: Path(v) for k, v in run_paths.items()})
    n.require(local["candidate_binary"] == binary, "different candidate run")
    return local


def validate_report(report_dir, candidate_root, revision, run_paths=None):
    """Recompute every report byte, optionally using relocated source files.

    run_paths maps a subset of RUN_PATHS to absolute local paths. Unmapped
    entries keep their recorded locations. With a mapping, candidate_binary
    always belongs to candidate_root. Preserve the original logs verbatim.
    """
    report_dir, candidate_root = Path(report_dir), Path(candidate_root)
    evidence = report_dir/"evidence.json"
    n.require(not report_dir.is_symlink() and evidence.is_file() and not evidence.is_symlink(),
              "expected a separate supplement evidence file")
    saved = json.loads(evidence.read_bytes())
    paths = saved["run"]["paths"]
    local = replay_paths(paths, candidate_root, run_paths)
    with TemporaryDirectory() as tmp:
        fresh = Path(tmp)/"recomputed"
        args = SimpleNamespace(**local, recorded_paths=paths, report=fresh, revision=revision)
        report(args, complete=True)
        n.require({p.name for p in fresh.iterdir()} == {p.name for p in report_dir.iterdir()},
                  "supplement report inventory mismatch")
        for p in fresh.iterdir():
            original = report_dir/p.name
            n.require(original.is_file() and not original.is_symlink() and n.sha(p) == n.sha(original),
                      f"changed supplement report: {p.name}")
        rows = list(n.compare.read(fresh/"companions.csv"))
        n.require(len(rows) == 20 and {r["parent_hash"]: r["world_hash"] for r in rows} == IDS,
                  "unexpected office20 pairing")
        return {r["parent_hash"]: r["gate"] for r in rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in (*RUN_PATHS, "report"):
        parser.add_argument("--"+key.replace("_", "-"), type=Path,
                            required=key in ("published", "inputs", "out"))
    parser.add_argument("--revision")
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    try:
        if args.revision or args.report or any(getattr(args, k) for k in RUN_PATHS[3:]):
            n.require(args.report, "provide --report with run details")
            return report(args)
        rows = (verify if args.verify else generate)(args.published, args.inputs, args.out)
        print(f"{len(rows)} verified office20 companions in {args.out / 'worlds'}")
        return 0
    except n.ERRORS as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
