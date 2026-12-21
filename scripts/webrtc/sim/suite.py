"""Prepare a sealed WebRTC simulation suite, run disjoint shards, and verify the union."""

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import csv
import itertools
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from inventory import (LOCK, MODES, ROUTES, ROOT, canonical, check, digest, environment,
                       git, prepare, read, sha, write, fields)
from evidence import validate_connection
from slots import validate_slots
from text_evidence import validate_text

OUTPUTS = ("result.tsv", "run.txt", "WEBRTC.lock", "input.world", "metrics.tsv", "rtc.tsv",
           "network.tsv", "accepted.tsv", "sources.csv", "control.tsv", "timing-all.txt")
PHASES = [f"phase-{i:02}" for i in range(16)]
TABLES = ("display.csv", "slots.csv", "text.csv", "timing.txt")
NAMES = {"marker": "Marked", "text": "Text", "replay": "Original"}


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def dataset(out, binary=None):
    manifest = out / "manifest.json"
    seal = load(out / "seal.json")["sha256"]
    check(sha(manifest) == seal, "broken manifest seal")
    meta = load(manifest)
    check(meta["schema"] == 1, "unknown manifest")
    for rel, expected in meta["inputs"].items():
        check(sha(out / rel) == expected, f"altered roster: {rel}")
    if binary is not None:
        check(sha(binary) == meta["binary"], "candidate binary changed")
        check(sha(LOCK) == meta["lock"], "WebRTC version changed")
        check(git("rev-parse", "HEAD") == meta["revision"], "candidate revision changed")
    else:
        for rel, expected in meta["historical"].items():
            check(sha(out / rel) == expected, f"altered historical input: {rel}")
    rows = load(out / "cases.json")
    check(rows and len({(r["namespace"], r["case"]) for r in rows}) == len(rows), "duplicate case")
    check(Counter(r["namespace"] for r in rows) == meta["counts"], "lost namespace")
    paths = {r["sha256"] + ".world" for r in rows}
    check(paths == {p.name for p in (out / "worlds").iterdir()}, "world roster changed")
    for name in paths:
        check(sha(out / "worlds" / name) == name[:-6], f"world input changed: {name}")
    return meta, rows, seal


def expand(rows):
    """Keep all logical obligations; share only byte-identical physical runs."""
    tasks = {}
    origins = defaultdict(list)
    for row in rows:
        # Multiple PCs require a common network seed, offset and direction per pair.
        # Replaying these one at a time would turn a fairness test into an easier test.
        if row["shared"]:
            continue
        ipv6 = "v6" in row["name"].lower()
        for mode, route in itertools.product(MODES, ROUTES):
            run = dict(world=row["sha256"], mode=mode, route=route, seed=row["seed"],
                       source_fps=row["fps"], fps=min(row["fps"], 60), ipv6=ipv6)
            key = digest(run)
            check(tasks.setdefault(key, run) == run, "execution collision")
            origins[key].append(row)
    check(sum(map(len, origins.values())) == sum(not r["shared"] for r in rows) * 6,
          "missing mode or route")
    check(tasks, "empty execution roster")
    return tasks, origins


def shard(value):
    try:
        i, n = map(int, value.split("/"))
        if 0 <= i < n:
            return i, n
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("shard uses zero-based i/n, 0 <= i < n")


def command(binary, world, target, task):
    cmd = [str(binary), "--world", str(world), "--out", str(target), "--mode", task["mode"],
           "--route", task["route"]]
    if task["fps"] != task["source_fps"]:
        cmd.extend(["--fps", str(task["fps"])])
    if task["ipv6"]:
        cmd.append("--ipv6")
    return cmd


def files(folder):
    return {p.relative_to(folder).as_posix(): sha(p)
            for p in sorted(folder.rglob("*")) if p.is_file() and p != folder / "receipt.json"}


def validate_network(rows, relay, ipv6=False, needs_input=False):
    overhead = (48 if ipv6 else 28) + (17 if relay else 0)
    active = {2, 3, 4, 5} if relay else {0, 1}
    seen = set()
    for row in rows:
        r = {name: int(value) for name, value in row.items()}
        route = r["route"]
        check(route not in seen and all(n >= 0 for n in r.values()), "invalid network counters")
        seen.add(route)
        check(r["wire_bytes"] == r["media_wire_bytes"] + r["quic_wire_bytes"], "wire byte mismatch")
        check(r["delivered"] == r["media_delivered"] + r["quic_delivered"],
              "mixed delivery mismatch")
        retired = r["delivered"] + r["media_drops"] + r["quic_drops"]
        check(retired + r["media_pending"] <= r["datagrams"], "inconsistent packet counter")
        if route in active:
            media_packets = r["media_delivered"] + r["media_drops"] + r["media_pending"]
            quic_packets = r["datagrams"] - media_packets
            check(r["media_delivered"] > 0, "missing media direction")
            check(r["media_wire_bytes"] > overhead * media_packets, "missing media payload")
            check((quic_packets == r["quic_wire_bytes"] == 0) or
                  (quic_packets > 0 and r["quic_wire_bytes"] > overhead * quic_packets),
                  "missing control payload")
            check(r["wire_bytes"] >= r["datagrams"] * overhead, "missing protocol overhead")
            check(r["datagrams"] >= 1 + int(r["quic_wire_bytes"] > 0), "mixed datagram")
            if needs_input:
                check(r["quic_delivered"] > 0, "missing input or feedback direction")
        else:
            check(r["wire_bytes"] == 0 and r["datagrams"] == 0, "unexpected alternate route")
    check(seen == set(range(6)), "incomplete route inventory")


def requirements(path, task):
    # The frozen world determines which evidence is mandatory, before any packet arrives.
    source = fields(path)
    rate, fps = int(source["fps"]), task["fps"]
    phases = []
    for i in range(int(source["phases"])):
        spec = dict(part.split("=", 1) for part in source[f"phase.{i}"].split())
        frames = (int(spec["frames"]) * fps + rate - 1) // rate
        if frames:
            phases.append((spec["action"], frames))
    check(phases, "empty workload")
    if task["mode"] == "text":
        left = sum(n for _, n in phases)
        phases = []
        for action, seconds in itertools.cycle([("typing", 1), ("idle", 1), ("scrolling", 3),
                                                ("idle", 1), ("switching", 1), ("idle", 1)]):
            if not left:
                break
            n = min(left, fps * seconds)
            phases.append((action, n))
            left -= n
    actions = {a for a, _ in phases}
    requires_input = task["mode"] != "replay" and bool(actions - {"idle", "video"})
    if actions == {"idle"}:
        return "startup", False
    if actions <= {"idle", "video"}:
        return "playback", False
    start, durations = 0, []
    for action, frames in phases:
        if action in ("video", "scrolling", "dragging"):
            durations.append((start + frames) * 1000000 // fps - start * 1000000 // fps)
        start += frames
    if not durations:
        return "interaction", requires_input
    return ("motion" if max(durations) >= 1200000 else "short"), requires_input


def validate_timing(lines, scope, needs_input, rejected, fps, initial_r, ids=None, shown=None):
    data = defaultdict(list)
    for line in lines:
        parts = line.split()
        if parts and parts[0] in ("requirements", "smoothness", "responses", "action",
                                   "freshness", "tail", "motion", "fresh", "short", "continuous"):
            data[parts[0]].append(dict(t.split("=", 1) for t in parts[1:]))
    req, = data["requirements"]
    timing, = data["smoothness"]
    responses, = data["responses"]
    check(int(req["bad"]) == rejected and req["scope"] == scope
          and req["input_required"] == str(needs_input).lower(), "inconsistent timing criteria")
    check(int(timing["fps"]) == fps and timing["valid"] == "true"
          and timing["cadence"] == timing["verdict"] == "pass", "inconsistent timeline")
    if scope == "startup":
        first = int(req["first_picture_us"])
        psnr = float(req["first_picture_db"])
        check(rejected == 0 and 0 <= first <= 1_000_000 and int(req["clear_us"]) == first
              and math.isfinite(psnr) and psnr >= 38, "invalid first picture")
    ages, = data["freshness"]
    check(initial_r == int(responses["unloaded_r_us"]) == int(ages["r_upper_bound_us"]),
          "inconsistent initial RTT")
    limit = initial_r + (1_000_000 * (60 + fps) + 60 * fps - 1) // (60 * fps) + 30_000
    if scope != "startup":
        check(fps in (30, 60) and int(ages["age_limit_us"]) == limit,
              "picture age budget mismatch")
        check(ages["settled"] == "pass" and 0 < len(data["tail"]) == int(ages["settled_targets"])
              == int(ages["settled_seen"]), "missing final state")
        for tail in data["tail"]:
            age = int(tail["visible_us"]) - int(tail["generated_us"])
            check(tail["timely"] == "pass" and 0 <= age == int(tail["age_us"]) <= limit,
                  "late final state")
        if scope == "interaction":
            check(0 <= int(ages["first_wait_us"]) <= limit and 0 <= int(ages["age_p95_us"]) <= limit,
                  "late interaction")
    motions = data["motion"]
    check(bool(motions) == (scope in ("motion", "short", "playback"))
          and len(motions) == len(data["fresh"]), "missing movement evidence")
    short, runs, group = [], [], []
    for i, (motion, fresh) in enumerate(zip(motions, data["fresh"])):
        check(int(motion["index"]) == i == int(fresh["index"]) and fresh["smooth"] == "pass"
              and motion["cadence"] == "pass" and 0 <= int(fresh["first_wait_us"]) <= limit
              and 0 <= int(fresh["age_p95_us"]) <= limit
              and (fresh["max_gap_us"] == "NA" or 0 <= int(fresh["max_gap_us"]) <= 100000),
              "incomplete or late movement")
        if int(motion["end_us"]) - int(motion["start_us"]) < 1_200_000:
            short.append(i)
        group.append(i)
        if fresh["continues"] == "false":
            if len(group) > 1 and any(g in short for g in group):
                runs.append((motions[group[0]]["start_us"], motion["end_us"]))
            group = []
    check(not group and short == [int(x["index"]) for x in data["short"]],
          "missing short movement")
    check(runs == [(x["start_us"], x["end_us"]) for x in data["continuous"]]
          and all(x["cadence"] == "pass" for x in data["continuous"]), "missing movement boundary")
    actions = data["action"]
    check(needs_input == bool(actions) and len(actions) == int(responses["issued"])
          == int(responses["visible"]), "missing input observations")
    if actions:
        check(ids is not None and shown is not None and len(ids) == len(shown) == len(actions),
              "input and display ledgers differ")
        delays = []
        for i, action in enumerate(actions, 1):
            issued, injected, changed, visible = (int(action[k]) for k in
                                                  ("issued_us", "injected_us", "changed_us", "visible_us"))
            check(int(action["id"]) == i and 0 <= issued <= injected <= changed <= visible,
                  "invalid action timeline")
            check(ids and shown and ids.get(i) == (issued, injected, changed)
                  and shown.get(i) == visible, "action does not match source or display")
            delays.append(visible - issued)
        q95 = sorted(delays)[(len(delays) * 95 - 1) // 100]
        check(timing["input"] == "pass" and int(responses["visible_p95_us"]) == q95 <= limit,
              "input latency over budget")


def observations(folder, task, meta):
    for name in OUTPUTS + (("text-reference.csv",) if task["mode"] == "text" else ()):
        check((folder / name).stat().st_size, f"empty {name}")
    check(sha(folder / "input.world") == task["world"], "different input in result")
    check(sha(folder / "WEBRTC.lock") == meta["lock"], "different WebRTC.lock")
    config = dict(pair.split("=", 1) for pair in (folder / "run.txt").read_text().split()
                  if "=" in pair)
    check(config["mode"] == NAMES[task["mode"]] and config["relay"] == str(task["route"] == "relay").lower()
          and config["ipv6"] == str(task["ipv6"]).lower() and int(config["fps"]) == task["fps"]
          and int(config["seed"]) == task["seed"] and config["clock"] == "simulated"
          and config["phases"] == "16" and config["display_hz"] == "60",
          "mode, route, clock or seed mismatch")
    check(re.fullmatch(r"[0-9a-f]{16}", config["world"]), "missing world hash")
    result = list(read(folder / "result.tsv", "\t"))
    check(len(result) == 1 and result[0]["reason"] and
          result[0]["status"] in ("pass", "fail", "unknown"), "invalid result")
    status, reason = result[0]["status"], result[0]["reason"]
    metrics = list(read(folder / "metrics.tsv", "\t"))
    check([r["phase"] for r in metrics] == list(map(str, range(16))), "missing or duplicate phase")
    check(set(PHASES) == {p.name for p in folder.glob("phase-*")}, "unexpected phase directory")
    scope, needs_input = requirements(folder / "input.world", task)
    if status == "pass":
        rejected = validate_connection(folder, needs_input, task["ipv6"])
        validate_slots(folder, PHASES, task)
        ids = {int(row["action_id"]): tuple(int(row[k]) for k in ("issued_us", "injected_us", "generated_us"))
               for row in read(folder / "sources.csv") if row["action_id"]}
    for phase, r in zip(PHASES, metrics):
        for name in TABLES:
            path = folder / phase / name
            check(path.stat().st_size, f"missing phase evidence {phase}/{name}")
        if status == "pass":
            check(r["scope"] == scope and r["input_required"] == str(needs_input).lower(),
                  f"wrong workload criteria: {phase}")
            required = ["cadence", "timing"]
            if task["mode"] != "replay":
                required.append("display")
            if needs_input:
                required.append("input")
            check(all(r[k] == "Some(true)" for k in required), f"inconsistent result: {phase}")
            timing = (folder / phase / "timing.txt").read_text().splitlines()
            shown = {int(row["action_id"]): int(row["at_us"])
                     for row in read(folder / phase / "slots.csv") if row["action_id"]} if needs_input else {}
            validate_timing(timing, scope, needs_input, rejected, task["fps"], int(r["r_us_initial"]),
                            ids, shown)
    if status == "pass":
        validate_network(read(folder / "network.tsv", "\t"), task["route"] == "relay",
                         task["ipv6"], needs_input)
        if task["mode"] == "text":
            validate_text(folder, PHASES)
        for name, delimiter in [("sources.csv", ","), ("accepted.tsv", "\t"), ("network.tsv", "\t")]:
            check(next(read(folder / name, delimiter), None), f"no evidence: {name}")
    return status, reason, config["world"]


def audit(folder, task, meta, seal):
    try:
        check(folder.is_dir() and not folder.is_symlink(), "missing run")
        receipt = load(folder / "receipt.json")
        check(receipt["seal"] == seal and receipt["task"] == task, "run does not belong to this plan")
        check(receipt["files"] == files(folder), "evidence changed since completion")
        if receipt["exit"] != 0:
            return "unknown", receipt["error"] or f"exit {receipt['exit']}", ""
        return observations(folder, task, meta)
    except (ValueError, TypeError, OSError, KeyError, IndexError, csv.Error) as error:
        return "unknown", str(error), ""


def run_one(out, binary, timeout, key, task, meta, seal):
    target = out / "runs" / key
    if target.exists():
        # Never replace a failure with a later attempt or reuse stale data.
        return audit(target, task, meta, seal)[0]
    staging = target.with_name(key + ".partial")
    staging.mkdir()
    world = out / "worlds" / (task["world"] + ".world")
    started = time.monotonic()
    err = ""
    with (staging / "process.log").open("xb") as log:
        before = staging / "output"
        # The runner only accepts new/empty output directories.
        cmd = command(binary, world, before, task)
        try:
            result = subprocess.run(cmd, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT,
                                    env=environment(), timeout=timeout, check=False)
            code = result.returncode
            if code and (before / "result.tsv").is_file():
                reason = next(read(before / "result.tsv", "\t"), {}).get("reason")
                if reason:
                    err = f"exit {code}: {reason}"
        except subprocess.TimeoutExpired:
            code, err = -1, f"timeout after {timeout}s"
        except OSError as error:
            code, err = -1, str(error)
    if before.is_dir():
        for item in before.iterdir():
            item.rename(staging / item.name)
        before.rmdir()
    write(staging / "receipt.json", dict(task=task, seal=seal, exit=code, error=err,
          argv=cmd, elapsed_s=time.monotonic() - started, files=files(staging)))
    staging.rename(target)
    if code != 0:
        return "unknown"
    try:
        return observations(target, task, meta)[0]
    except (ValueError, TypeError, OSError, KeyError, IndexError, csv.Error):
        return "unknown"


def run(args):
    out, binary = args.out, args.bin
    meta, rows, seal = dataset(out, binary)
    tasks, _ = expand(rows)
    i, n = args.shard
    keys = [k for k in tasks if int(k, 16) % n == i]
    check(keys, "empty shard")
    (out / "runs").mkdir(exist_ok=True)

    def one(k):
        return run_one(out, binary, args.timeout, k, tasks[k], meta, seal)

    totals = Counter()
    print(canonical(dict(shard=f"{i}/{n}", planned=len(keys), total=len(tasks))), flush=True)
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for step, status in enumerate(pool.map(one, keys), 1):
            totals[status] += 1
            if step % 100 == 0 or step == len(keys):
                print(canonical(dict(finished=step, counts=totals)), flush=True)
    check(sha(binary) == meta["binary"], "binary changed during run")
    # Only verify may issue a release verdict.
    if n == 1:
        return verify(out)
    return 2 if totals["unknown"] else 1 if totals["fail"] else 0


def verdict(counts):
    if counts.get("fail"):
        return "fail"
    if counts.get("unknown") or not counts.get("pass"):
        return "unknown"
    return "pass"


def verify(out, release=False):
    meta, rows, seal = dataset(out)
    tasks, origins = expand(rows)
    folder = out / "runs"
    present = {p.name for p in folder.iterdir()} if folder.exists() else set()
    missing, extra = tasks.keys() - present, present - tasks.keys()
    unresolved = load(out / "uncovered.json")
    status = Counter()
    groups = defaultdict(Counter)
    sources = defaultdict(Counter)
    by_origin = {(r["namespace"], r["case"]): r for r in rows}
    families = {label: Counter() for label in ("Microsoft", "4G", "5G", "other")}
    report = out / "coverage.tsv"
    with report.with_suffix(".partial").open("w", encoding="utf-8", newline="") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        writer.writerow(("namespace", "case", "sha256", "key", "mode", "route", "fps", "status", "reason"))
        for key, task in tasks.items():
            outcome, reason, observed = audit(folder / key, task, meta, seal) if key in present else (
                "unknown", "missing run", "")
            if observed and any(row["world_hash"] and row["world_hash"] != observed
                                for row in origins[key]):
                outcome, reason = "unknown", "wrong recorded world identity"
            status[outcome] += 1
            for row in origins[key]:
                groups[row["namespace"]][outcome] += 1
                sources[row["group"]][outcome] += 1
                families[row["family"]][outcome] += 1
                writer.writerow((row["namespace"], row["case"], row["sha256"], key,
                                 task["mode"], task["route"], task["fps"], outcome, reason))
        applicable = {g: verdict(families[g]) for g in ("Microsoft", "4G", "5G")}
        for row in unresolved:
            groups[row["namespace"]]["unknown"] += 1
            original = by_origin.get((row["namespace"], row["case"]))
            if original:
                sources[original["group"]]["unknown"] += 1
                families[original["family"]]["unknown"] += 1
            writer.writerow((row["namespace"], row["case"], "", "", "", "", "", "unknown", row["reason"]))
    report.with_suffix(".partial").replace(report)
    incomplete = bool(missing or extra or status["unknown"] or
                      any(not families[g] for g in ("Microsoft", "4G", "5G")))
    adapted = "unknown" if incomplete else verdict(status)
    mandatory = {g: verdict(families[g]) for g in ("Microsoft", "4G", "5G")}
    simulated = adapted
    if adapted == "pass" and any(v != "pass" for v in mandatory.values()):
        simulated = "unknown"
    full = "unknown" if incomplete or unresolved else simulated
    summary = dict(seal=seal, revision=meta["revision"], tasks=len(tasks), results=status,
                   missing=sorted(missing), unexpected=sorted(extra), unresolved=len(unresolved),
                   groups=groups, sources=sources, families=families, coverage=sha(report),
                   mandatory_adapted=applicable,
                   mandatory_scope="network scenes; independent device costs and hardware excluded",
                   adapted=adapted, simulation=simulated, mandatory=mandatory, release=full,
                   independent=[dict(row, status="unknown") for row in unresolved])
    pending = out / "summary.partial"
    pending.write_text(canonical(summary) + "\n", encoding="utf-8")
    pending.replace(out / "summary.json")
    print(canonical(dict(adapted=adapted, simulation=simulated, mandatory=mandatory, release=full, results=status,
                         missing=len(missing), unexpected=len(extra), unresolved=len(unresolved))))
    return {"unknown": 2, "fail": 1, "pass": 0}[full if release else simulated]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for cmd in ("prepare", "run", "verify"):
        p = commands.add_parser(cmd)
        p.add_argument("--out", type=lambda path: Path(path).resolve(), required=True)
        if cmd != "verify":
            p.add_argument("--bin", type=lambda path: Path(path).resolve(), required=True)
        if cmd == "prepare":
            p.add_argument("--export", type=lambda path: Path(path).resolve(), required=True)
        if cmd == "run":
            p.add_argument("--shard", type=shard, default=(0, 1))
            p.add_argument("--jobs", type=int, default=1)
            p.add_argument("--timeout", type=int, default=3600)
        if cmd == "verify":
            p.add_argument("--release", action="store_true",
                           help="also require all non-simulation and unported evidence")
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.out, args.bin, args.export)
        _, rows, seal = dataset(args.out, args.bin)
        tasks, _ = expand(rows)
        print(canonical(dict(state="prepared", seal=seal, cases=len(rows), tasks=len(tasks),
                             unresolved=len(load(args.out / "uncovered.json")))))
        return 0
    if args.command == "verify":
        return verify(args.out, args.release)
    check(args.jobs > 0 and args.timeout > 0, "positive jobs and timeout required")
    return run(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, TypeError, KeyError, OSError, subprocess.SubprocessError, csv.Error) as error:
        print(f"incomplete: {error}", file=sys.stderr)
        sys.exit(2)
