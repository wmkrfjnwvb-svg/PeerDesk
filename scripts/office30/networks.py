"""Offline gate for the published 98a4470 office network suites. No simulation."""
import argparse
from collections import Counter, defaultdict
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import compare  # noqa: E402

spec = importlib.util.spec_from_file_location("paired_compare", HERE.parent/"paired-compare.py")
strict = importlib.util.module_from_spec(spec)
spec.loader.exec_module(strict)

# Pin the release manifest, not a list of candidate results.
RELEASE = "491e1204da6a2e39069597bf09382cbf3cae3b0bc717185eae167681b1bfb49e"
BUILD = ["cargo", "build", "--locked", "--release", "-p", "peerdesk-e2e", "--features",
         "h264-link-service,h264-batch-confidence,h264-stationary-band", "--example", "batch"]
REQUIRED_FILES = set(("arrivals.csv debug.csv encode.log features.csv feedback.csv frames.csv "
                      "freshness.csv measures.csv network.csv.gz office30.txt opportunities.csv "
                      "pacing.csv phases.txt result.csv temporal.txt trace.txt").split())
COUNTS = {"ms144": {"ms144": 144},
          "office20": {"mmsys24-office": 16, "mixed-office": 4},
          "pop94": {"ms-access": 24, "ucc4g": 26, "lumos5g": 8, "5gophers": 7,
                    "starlink": 3, "synthetic-access": 26}}
GATES = ("strict", "steady", "motion", "dynamic_quality", "same_source", "static",
         "switch", "typing")
ERRORS = (ValueError, OSError, KeyError, TypeError, IndexError, OverflowError, csv.Error)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def hashes(path):
    return {Path(name).as_posix(): digest for digest, name in
            (line.split(maxsplit=1) for line in path.read_text().splitlines())}


def release(path):
    require(sha(path/"SHA256SUMS") == RELEASE, "expected 98a4470-fc80f0b release manifest")
    files = hashes(path/"SHA256SUMS")
    required = ["inputs/ms144.sha256", "inputs/worlds.sha256", "inputs/office20.csv",
                "inputs/pop94.csv"]
    for suite in COUNTS:
        required.extend([f"logs/{suite}.runs.csv", f"logs/{suite}.index.csv"])
    for name in required:
        require(sha(path/name) == files[name], f"modified release file: {name}")


def access(tag):
    if tag.startswith("trace-ucc-"):
        return "ucc4g"
    return {"trace-ms": "ms-access", "trace-lumos5g": "lumos5g",
            "trace-5gophers": "5gophers", "trace-starlink": "starlink"}.get(tag, "synthetic-access")


def inventory(args, suite, sources=None):
    """Bind official source groups and each input digest to a frozen world."""
    inputs = args.published/"inputs"
    runs = [r for r in compare.read(args.published/"logs"/(suite+".runs.csv")) if r["version"] == "v1"]
    groups, expected = {}, {}
    if suite == "ms144":
        worlds = hashes(inputs/"ms144.sha256")
        for path, digest in worlds.items():
            expected[Path(path).stem] = ("ms144", args.repo/path, digest)
    else:
        worlds = hashes(inputs/"worlds.sha256")
        by_name = {r["name"]: r["world_hash"] for r in runs}
        for r in compare.read(inputs/(suite+".csv")):
            if suite == "pop94":
                key, group = r["world_hash"], access(r["public"])
                path = "pop/"+key+".world"
            else:
                key = by_name[r["name"]]
                group = {"mmsys24": "mmsys24-office", "synthetic-mix": "mixed-office"}[r["source"]]
                path = "mmsys/office/"+r["file"]
            expected[key] = group, args.inputs/path, worlds[path]
    for key, (group, path, digest) in expected.items():
        require(sha(path) == digest, f"{suite}/{key}: input differs from release")
        if sources is not None:
            sources[path.name] = (path, digest)
        groups[key] = group
    require(Counter(groups.values()) == COUNTS[suite], f"{suite}: incomplete official group list")
    require(set(groups) == {r["world_hash"] for r in runs} and len(groups) == len(runs),
            f"{suite}: frozen coverage mismatch")
    files = defaultdict(dict)
    for r in compare.read(args.published/"logs"/(suite+".index.csv")):
        version, folder, key, name = r["path"].split("/")
        if version == "v1":
            require(folder == suite and key in groups, "unexpected frozen file")
            files[key][name] = r["sha256"]
    for key in groups:
        require(len(files[key]) == 13, f"{key}: incomplete frozen log index")
        for name, digest in files[key].items():
            require(sha(args.baseline/suite/key/name) == digest, f"{suite}/{key}: changed v1 {name}")
    return groups


def command(suite, jobs):
    require(suite in COUNTS and type(jobs) is int and jobs > 0, "invalid suite or jobs")
    return ["./batch", "--office30", "--temporal", "--jobs", str(jobs), "--archive",
            suite, "--out", suite+".csv", "worlds/"+suite]


def validate_identity(args, manifest, complete=True):
    require(isinstance(manifest, dict) and manifest["schema"] == 1
            and manifest["release"] == RELEASE and manifest["build"] == BUILD,
            "unexpected build or release")
    rev = manifest["revision"]
    require(re.fullmatch("[0-9a-f]{40}", rev), "full Git commit required")
    proc = subprocess.run(["git", "cat-file", "-t", rev], cwd=args.repo,
                          capture_output=True, text=True)
    require(proc.returncode == 0 and proc.stdout.strip() == "commit", "unknown Git commit")
    if getattr(args, "revision", None):
        require(rev == args.revision, "candidate revision mismatch")
    binary = args.candidate/"batch"
    require(not binary.is_symlink() and binary.stat().st_size > 0 and
            sha(binary) == manifest["binary_sha256"], "batch SHA256 mismatch")
    if getattr(args, "binary", None):
        require(sha(args.binary) == manifest["binary_sha256"], "external binary mismatch")
    suites = manifest["suites"]
    require(isinstance(suites, dict) and suites.keys() <= COUNTS.keys(), "unknown suites")
    if complete:
        require(suites.keys() == COUNTS.keys() and manifest["state"] == "complete",
                "incomplete candidate manifest")


def candidate_files(root, suite, expected, sources):
    """Hash all batch artifacts, including the exact inputs passed to the binary."""
    staged = root/"worlds"/suite
    require(not (root/"worlds").is_symlink() and not staged.is_symlink()
            and {p.name for p in staged.iterdir()} == sources.keys(), "staged input set mismatch")
    for name, (_, digest) in sources.items():
        require(sha(staged/name) == digest, f"{suite}: staged input mismatch {name}")
    base = root/suite
    require(not base.is_symlink() and {p.name for p in base.iterdir()} == expected.keys(),
            f"{suite}: archive world set mismatch")
    files = [root/(suite+".csv"), root/(suite+".log"), *staged.iterdir()]
    for key in expected:
        folder = base/key
        require(not folder.is_symlink() and REQUIRED_FILES <= {p.name for p in folder.iterdir()},
                f"{suite}/{key}: incomplete archive")
        files.extend(folder.iterdir())
    require(all(p.is_file() and not p.is_symlink() for p in files), "expected regular files")
    return {p.relative_to(root).as_posix(): sha(p) for p in sorted(files)}


def validate_suite(root, suite, entry, expected, sources):
    require(entry["argv"] == command(suite, entry["jobs"]) and type(entry["exit"]) is int
            and entry["exit"] == 0,
            f"{suite}: unexpected batch invocation")
    require(entry["files"] == candidate_files(root, suite, expected, sources),
            f"{suite}: candidate file hashes differ")


def verify_candidate(path, row):
    for marker in ("temporal", "office30"):
        require((path/(marker+".txt")).read_text().strip() == marker+"=1",
                f"{path.name}: missing {marker} mode")
    require(not (path/"virtual-decode.txt").exists(), "unexpected virtual decoder")
    current = strict.load_strict(path/"result.csv")
    require(current == {path.name: row}, f"{path.name}: batch CSV and archive disagree")


def unchanged_switches(world, a, b, opportunities):
    """Proof for the pinned synthetic popup semantics in e2e/content.rs only."""
    if a.phases != b.phases or a.changes != b.changes or len(opportunities) != 2:
        return set()
    lines = world.read_text(encoding="utf-8").splitlines()
    fps, = [int(line.split()[1]) for line in lines if line.startswith("fps ")]
    step = 1_000_000 // fps
    actions = [line for line in lines if line.startswith("phase.")]
    if len(actions) != len(a.phases):
        return set()
    proved = set()
    opened = False
    for i, (action, start, end) in enumerate(a.phases):
        if (action not in {"Idle", "Typing", "Scrolling", "Dragging", "Video", "Switching"}
                or (end-start) % step
                or actions[i] != f"phase.{i} action={action.lower()} frames={(end-start)//step}"):
            return set()
        if action != "Switching":
            continue
        changes = [s for s in a.changes if start <= s < end]
        if not opened:
            if changes != [start] or not all(ops.get(start) == ["true"] for ops in opportunities):
                return set()
            opened = True
        elif not changes and all(ops.get(t) == ["false"] for ops in opportunities
                                 for t in range(start, end, step)):
            proved.add(i+1)
    return proved


def opportunities(folder):
    ops = defaultdict(list)
    for r in compare.read(folder/"opportunities.csv"):
        ops[int(r["at_us"])].append(r["source_changed"])
    return ops


def pair(before, after, root, proved=()):
    """Give the existing comparison code a one-world view without copying large logs."""
    with TemporaryDirectory(dir=root) as scratch:
        a, b = Path(scratch)/"baseline", Path(scratch)/"candidate"
        for d, src in ((a, before), (b, after)):
            d.mkdir()
            (d/src.name).symlink_to(src.resolve(), target_is_directory=True)
        args = SimpleNamespace(baseline=a, candidate=b, display_phases=16, pauses=[],
                               lag=0, manifest=None, require_30=True)
        n, tables = compare.compare(args)
        require(n == 1, "expected a single pair")
        # A proven stationary request has no generated target. Do not add
        # it to the numerator, the target denominator, or successful timings.
        no_change = {r["phase"] for r in tables["switches"]
                     if r["source_us"] is None and r["phase"] in proved}
        tables["switches"] = [r for r in tables["switches"] if r["phase"] not in no_change]
        failures = compare.check(tables, args)
    return tables, failures


def category(rule):
    table, _, metric = rule.partition(".")
    if table == "motion":
        if "steady" in metric:
            return "steady"
        return "dynamic_quality" if metric == "luma_p10_db" else "motion"
    return {"paired": "same_source", "still": "static", "switches": "switch",
            "typing": "typing"}.get(table, "motion")


def evaluate(tables, failures, regressions):
    """Keep negative evidence separate from a missing measurement."""
    motion, switches = tables["motion"], tables["switches"]
    still = [r for r in tables["still"] if not r["startup"]]
    paired = [r for r in tables["paired"] if r["action"] in ("Dragging", "Scrolling")]
    missing = set()
    if not motion or any(not r["candidate_steady_window_us"] for r in motion):
        missing.add("steady")
    if not motion or any(r["candidate_gap_p95_ms"] is None for r in motion):
        missing.add("motion")
    if not motion or any(r[s+"_luma_p10_db"] is None for r in motion for s in compare.SIDES):
        missing.add("dynamic_quality")
    if not paired or any(not r["common"] for r in paired):
        missing.add("same_source")
    if not still or any(r[s+"_end_db"] is None for r in still for s in compare.SIDES):
        missing.add("static")
    if not switches or any(r["source_us"] is None for r in switches):
        missing.add("switch")
    if not tables["typing"] or any(not r["sources"] for r in tables["typing"]):
        missing.add("typing")
    failed = {category(k) for k in failures}
    if regressions:
        failed.add("strict")
    result = {k: "fail" if k in failed else "insufficient" if k in missing else "pass" for k in GATES}
    result.update(gate="fail" if failed else "insufficient" if missing else "pass",
                  insufficient="|".join(sorted(missing)), strict_regressions=len(regressions),
                  rules=json.dumps(failures, sort_keys=True))
    for side in compare.SIDES:
        m = compare.metrics(tables, side)
        result[side+"_switch_status"] = json.dumps(m["switch_status"], sort_keys=True)
        for key in ("mean_new_fps", "mean_timely_fps", "mean_gap_p95_ms", "mean_advance_p95_ms",
                    "steady_eq30_pct", "steady_lt25_pct", "steady_max_gap_us", "mean_luma_p10_db",
                    "still_end_mean_db", "still_missing", "still_stable_p95_ms", "switch_all_p95_ms",
                    "switch_targets", "typing_coverage_pct", "steady_window_us", "steady_eq30_us",
                    "steady_lt25_us", "motion_no_advance", "motion_never_shown", "still_drop_gt3_ms"):
            result[side+"_"+key] = m[key]
    result.update(motion_common=sum(r["common"] for r in paired),
                  motion_worst_delta_p10_db=min(compare.values(paired, "delta_p10_db"), default=None),
                  motion_below_minus3=sum(r["below_minus3"] for r in paired))
    return result


def forward_outage(lines, duration):
    """Zero-service intervals from fixed-route forward capacity traces only.
    No simulator feedback enters this diagnostic and it never exempts a gate.
    """
    if not any(s.strip() == "seg_routes 0" for s in lines):
        return {}
    gaps = []
    for s in lines:
        if not re.match(r"^seg\.\S+\.fwd ", s):
            continue
        match = re.search(r" capacity=trace:repeat:([^ ]+)", s)
        if not match:
            continue
        slots = [tuple(map(int, term.split("@"))) for term in match[1].split(",")]
        span = sum(dt for dt, _ in slots)
        require(span > 0 and duration > 0, "empty capacity trace")
        for base in range(0, duration, span):
            at = base
            for dt, bps in slots:
                if at >= duration:
                    break
                if not bps and dt:
                    gaps.append((at, min(at + dt, duration)))
                at += dt
    merged = []
    for start, end in sorted(gaps):
        if merged and merged[-1][1] >= start:
            merged[-1] = merged[-1][0], max(merged[-1][1], end)
        else:
            merged.append((start, end))
    return dict(trace_zero_us=sum(b-a for a, b in merged),
                trace_zero_longest_us=max((b-a for a, b in merged), default=0),
                trace_zero_all=merged == [(0, duration)])


def detail(args, suite, key, row, log):
    before, after = args.baseline/suite/key, args.candidate/suite/key
    verify_candidate(after, row)
    old = strict.load_strict(before/"result.csv")
    regressions = list(strict.regressions(old, {key: row}))
    traces = [compare.load(folder) for folder in (before, after)]
    proved = set()
    if suite in ("ms144", "pop94"):
        world = args.candidate/"worlds"/suite/(key+".world")
        proved = unchanged_switches(world, *traces, [opportunities(d) for d in (before, after)])
    tables, failures = pair(before, after, args.out, proved)
    for failure in regressions:
        log.writerow((suite, key, "strict", "", "", failure))
    for name, rows in tables.items():
        for r in rows:
            if r["violations"]:
                log.writerow((suite, key, name, r["phase"], r["display_phase"], r["violations"]))
    result = evaluate(tables, failures, regressions)
    if suite == "pop94":
        result.update(forward_outage(world.read_text().splitlines(), traces[1].phases[-1][2]))
    result["switch_no_change_phases"] = "|".join(map(str, sorted(proved)))
    result["switch_no_change_count"] = len(proved)
    result["switch_unknown_count"] = len({r["phase"] for r in tables["switches"] if r["source_us"] is None})
    for side, trace in zip(compare.SIDES, traces):
        result.update({side+"_"+k: v for k, v in video(trace).items()})
    return result


def video(trace):
    """Additional diagnostic only. Keep video out of office motion denominators."""
    phases = [(a, b) for action, a, b in trace.phases if action == "Video"]
    rows = []
    for offset in range(16) if phases else ():
        first = compare.project(trace, offset, 16, [], 0).first
        for start, end in phases:
            sources = [s for s in trace.changes if start <= s < end]
            rows.append(compare.movement(sources, first, start, end))
    return dict(video_cases=len(rows), video_mean_new_fps=compare.mean(rows, "new_fps"),
                video_mean_gap_p95_ms=compare.mean(rows, "gap_p95_ms"),
                video_mean_luma_p10_db=compare.mean(rows, "luma_p10_db"),
                video_never_shown=sum(compare.values(rows, "never_shown")) if rows else None)


def write(path, rows):
    keys = list(dict.fromkeys(k for row in rows for k in row))
    with path.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, keys, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def group_result(suite, group, count, rows, problem=""):
    states = Counter(r["gate"] for r in rows)
    gate = ("invalid" if problem or len(rows) != count or states["invalid"]
            or states.keys() - {"pass", "fail", "insufficient", "invalid"} else
            "fail" if states["fail"] else "insufficient" if states["insufficient"] else "pass")
    result = dict(suite=suite, group=group, expected=count, checked=len(rows)-states["invalid"],
                  passed=states["pass"], failed=states["fail"], insufficient=states["insufficient"],
                  invalid=max(0, count-len(rows))+states["invalid"], gate=gate, problem=problem)
    for key in GATES:
        result[key+"_pass"] = sum(r.get(key) == "pass" for r in rows)
        result[key+"_fail"] = sum(r.get(key) == "fail" for r in rows)
        result[key+"_insufficient"] = sum(key in r.get("insufficient", "").split("|") for r in rows)
    for key in ("switch_no_change_count", "switch_unknown_count"):
        result[key] = sum(r.get(key, 0) for r in rows)
    for side in compare.SIDES:
        duration = sum(r.get(side+"_steady_window_us") or 0 for r in rows)
        for name in ("eq30", "lt25"):
            total = sum(r.get(side+"_steady_"+name+"_us") or 0 for r in rows)
            result[side+"_steady_"+name+"_pct"] = 100*total/duration if duration else None
    return result


def merge_case(parent, child):
    """Only a missing office20 measure may inherit a companion measurement."""
    require(parent["suite"] == "office20" and parent["world"] == child["parent_hash"]
            and parent["group"] == child["group"], "companion linked to wrong parent")
    result = dict(parent, original_gate=parent["gate"], companion_gate=child["gate"],
                  companion_world=child["world_hash"])
    for key in GATES:
        result["original_"+key] = parent[key]
        result["supplement_"+key] = child[key]
    result["supplement_post_switch_static"] = child["post_switch_static"]
    missing = set(filter(None, parent["insufficient"].split("|")))
    filled = []
    for field in ("switch", "static"):
        if field not in missing or parent[field] != "insufficient":
            continue
        status = child[field]
        if field == "static" and child["post_switch_static"] != "pass":
            status = child["post_switch_static"]
        if status == "pass" and field not in child.get("insufficient", "").split("|"):
            result[field] = "pass"
            missing.remove(field)
            filled.append(field)
    result["supplemented"] = "|".join(filled)
    result["insufficient"] = "|".join(sorted(missing))
    # Original numerical columns always belong to the parent, never to the child.
    gates = [result[k] for k in GATES] + [child[k] for k in GATES]
    gates.extend([child["gate"], child["post_switch_static"]])
    if child.get("insufficient"):
        gates.append("insufficient")
    if parent["gate"] != "insufficient":
        gates.append(parent["gate"])
    result["gate"] = ("invalid" if "invalid" in gates else "fail" if "fail" in gates else
                      "insufficient" if missing or any(g != "pass" for g in gates) else "pass")
    return result


def replacement_paths(path):
    """Resolve relative replacements against the JSON directory, not the run cwd."""
    import supplement

    def unique(pairs):
        mapping = dict(pairs)
        require(len(mapping) == len(pairs), "duplicate replacement path key")
        return mapping

    values = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
    require(isinstance(values, dict) and values and values.keys() <= set(supplement.RUN_PATHS),
            "expected a nonempty JSON object with known supplement path keys")
    mapped = {}
    for key, value in values.items():
        require(isinstance(value, str) and value.strip() and "\0" not in value,
                f"invalid replacement path for {key}")
        target = path.parent/value
        require(target.is_file() if key.endswith(("_binary", "_log")) else target.is_dir(),
                f"missing replacement path for {key}")
        mapped[key] = str(target.absolute())
    return mapped


def source_counts(prefix, rows):
    """Show failures independently of whether a measure was eligible to be filled."""
    stats = {prefix+"_worlds": len(rows)}
    keys = ["gate", *GATES]
    if prefix == "supplement":
        keys.append("post_switch_static")
    for key in keys:
        for status in ("pass", "fail", "insufficient", "invalid"):
            stats[f"{prefix}_{key}_{status}"] = sum(
                r.get(key) == status or
                (status == "insufficient" and key in r.get("insufficient", "").split("|"))
                for r in rows)
    return stats


def combined(args, identity, results, groups):
    """Validate all 20 children before crediting even one additional measure."""
    import supplement

    require(identity and all(g["gate"] != "invalid" for g in groups),
            "invalid official coverage or candidate provenance")
    parents = {r["world"]: r for r in results if r["suite"] == "office20"}
    plan = supplement.verify(args.published, args.inputs, args.supplement_root)
    rows = {r["parent_hash"]: r for r in plan}
    require(parents.keys() == rows.keys() and len(rows) == len(plan) == 20,
            "expected all 20 distinct frozen office20 parents")
    report = args.supplement_report
    evidence = report/"evidence.json"
    cases = report/"companions.csv"
    signed = (sha(evidence), sha(cases))
    options = {}
    if getattr(args, "supplement_paths", None):
        options["run_paths"] = replacement_paths(args.supplement_paths)
    verified = supplement.validate_report(report, args.candidate, identity["revision"], **options)
    children = list(compare.read(cases))
    require(signed == (sha(evidence), sha(cases))
            and identity["manifest_sha256"] == sha(args.candidate/"manifest.json"),
            "evidence changed during validation")
    index = {r["parent_hash"]: r for r in children}
    require(index.keys() == verified.keys() == parents.keys() and len(children) == 20,
            "missing or duplicated supplement evidence")
    for key, child in index.items():
        require(all(child[k] == v for k, v in rows[key].items())
                and child["gate"] == verified[key], f"{key}: unexpected supplement result")
    joined = [merge_case(r, index[r["world"]]) if r["suite"] == "office20"
              else dict(r, original_gate=r["gate"]) for r in results]
    summaries = [group_result(g["suite"], g["group"], g["expected"],
                              [r for r in joined if r["suite"] == g["suite"] and r["group"] == g["group"]])
                 for g in groups]
    for item in summaries:
        original = [r for r in results if (r["suite"], r["group"]) == (item["suite"], item["group"])]
        additional = [index[r["world"]] for r in original if r["suite"] == "office20"]
        item.update(source_counts("original", original))
        item.update(source_counts("supplement", additional))
    write(args.out/"combined_groups.csv", summaries)
    write(args.out/"combined_worlds.csv", joined)
    expected = {(s, k): n for s, counts in COUNTS.items() for k, n in counts.items()}
    coverage = Counter((r["suite"], r["group"]) for r in results)
    passed = (coverage == expected and len(summaries) == len(expected)
              and {(g["suite"], g["group"]): g["expected"] for g in summaries} == expected
              and all(g["gate"] == "pass" for g in summaries))
    return dict(combined_gate="pass" if passed else "blocked", combined_groups=summaries,
                supplement_evidence_sha256=signed[0], supplement_cases_sha256=signed[1],
                supplement_status=dict(Counter(verified.values())))


def run(args):
    release(args.published)
    args.out.mkdir(exist_ok=True, parents=True)
    require(not any(args.out.iterdir()), "use a new output directory")
    results, groups = [], []
    identity, invalid = {}, ""
    try:
        manifest = json.loads((args.candidate/"manifest.json").read_text(encoding="utf-8"))
        validate_identity(args, manifest)
        identity = {k: manifest[k] for k in ("revision", "binary_sha256", "build")}
        identity["manifest_sha256"] = sha(args.candidate/"manifest.json")
    except ERRORS as exc:
        invalid = str(exc)
    with (args.out/"violations.csv").open("w", encoding="utf-8", newline="") as f:
        log = csv.writer(f, lineterminator="\n")
        log.writerow(("suite", "world", "table", "phase", "display_phase", "violation"))
        for suite, counts in COUNTS.items():
            problem, rows = "", []
            try:
                require(not invalid, invalid)
                sources = {}
                expected = inventory(args, suite, sources)
                validate_suite(args.candidate, suite, manifest["suites"][suite], expected, sources)
                batch = strict.load_strict(args.candidate/(suite+".csv"))
                paths = {p.name for p in (args.candidate/suite).iterdir() if p.is_dir()}
                if paths != expected.keys() or batch.keys() != expected.keys():
                    problem = "archive or batch world set mismatch"
                for key, group in sorted(expected.items()):
                    result = dict(suite=suite, group=group, world=key, error="")
                    try:
                        require(key in batch and key in paths, "missing world")
                        result.update(name=batch[key]["name"], seed=batch[key]["seed"])
                        result.update(detail(args, suite, key, batch[key], log))
                    except ERRORS as exc:
                        result.update(gate="invalid", error=str(exc))
                    rows.append(result)
            except ERRORS as exc:
                problem = str(exc)
            results.extend(rows)
            for group, count in counts.items():
                groups.append(group_result(suite, group, count,
                                           [r for r in rows if r["group"] == group], problem))
    write(args.out/"groups.csv", groups)
    if results:
        write(args.out/"worlds.csv", results)
    passed = all(r["gate"] == "pass" for r in groups)
    summary = dict(gate="pass" if passed else "blocked", baseline="98a4470", candidate=identity,
                   display_phases=16,
                   expected=sum(r["expected"] for r in groups), groups=groups,
                   notes=["Existing paired-compare --strict and office30 --require-30 both required.",
                          "Insufficient evidence blocks acceptance. Counts are worlds, not phases.",
                          "Insufficient counts overlap failures. Steady percentages weight measured window starts.",
                          "Each switch target and common source is sampled across 16 refresh offsets.",
                          "No-change and unknown counts count actions once. Proven unchanged repeat popup requests have no target and earn no successes.",
                          "Video cadence is diagnostic only. Original paired quality gates still apply.",
                          "Only the frozen 144+94+20 office worlds. No real input or panel evidence."])
    if getattr(args, "supplement_report", None):
        try:
            summary.update(combined(args, identity, results, groups))
        except ERRORS as exc:
            summary.update(combined_gate="invalid", supplement_error=str(exc))
        summary["notes"].append("Combined results only fill absent office20 switch/static evidence. "
                                "Parent metrics and the original 258-world gate are unchanged. "
                                "original_* and supplement_* report separate source counts. "
                                "A zero companion count means this group had no supplements.")
        passed = summary["combined_gate"] == "pass"
        print("combined:", summary["combined_gate"], summary.get("supplement_error", ""))
    (args.out/"summary.json").write_text(json.dumps(summary, indent=2, ensure_ascii=False)+"\n")
    for r in groups:
        print(r["group"], r["gate"], f'{r["passed"]}/{r["expected"]}', r["problem"])
    return int(not passed)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("published", "inputs", "baseline", "candidate", "out"):
        parser.add_argument("--"+name, type=Path, required=True)
    parser.add_argument("--repo", type=Path, default=HERE.parents[1],
                        help="repository containing crates/e2e/bench/ms144/worlds")
    parser.add_argument("--revision", help="require this full Git commit")
    parser.add_argument("--binary", type=Path, help="also match an independently supplied batch binary")
    parser.add_argument("--supplement-root", type=Path, help="pinned companion inputs and manifest.csv")
    parser.add_argument("--supplement-report", type=Path, help="revalidate and combine all 20 companions")
    parser.add_argument("--supplement-paths", type=Path,
                        help="JSON mapping of supplement path keys, relative to the JSON file")
    args = parser.parse_args(argv)
    if bool(args.supplement_report) != bool(args.supplement_root):
        parser.error("provide --supplement-report and --supplement-root together")
    if args.supplement_paths and not args.supplement_report:
        parser.error("--supplement-paths requires --supplement-report and --supplement-root")
    try:
        return run(args)
    except ERRORS as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
