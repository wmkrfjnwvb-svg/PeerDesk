"""Prepare a sealed WebRTC simulation suite, run disjoint shards, and verify the union."""

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import csv
import itertools
import json
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from inventory import (LOCK, MODES, ROUTES, ROOT, canonical, check, digest, environment,
                       git, prepare, read, sha, write)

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
    for phase, r in zip(PHASES, metrics):
        for name in TABLES:
            path = folder / phase / name
            check(path.stat().st_size, f"missing phase evidence {phase}/{name}")
        if status == "pass":
            required = ["cadence"] if task["mode"] == "replay" else ["timing", "display"]
            check(all(r[k] == "Some(true)" for k in required), f"inconsistent result: {phase}")
            check(next(read(folder / phase / "slots.csv"), None), f"no slots: {phase}")
            if task["mode"] == "text":
                check(next(read(folder / phase / "text.csv"), None), f"no text: {phase}")
    if status == "pass":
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
    families = {label: Counter() for label in ("Microsoft", "4G", "5G", "other")}
    report = out / "coverage.tsv"
    with report.with_suffix(".partial").open("w", encoding="utf-8", newline="") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        writer.writerow(("namespace", "case", "sha256", "key", "mode", "route", "fps", "status", "reason"))
        for key, task in tasks.items():
            verdict, reason, observed = audit(folder / key, task, meta, seal) if key in present else (
                "unknown", "missing run", "")
            if observed and any(row["world_hash"] and row["world_hash"] != observed
                                for row in origins[key]):
                verdict, reason = "unknown", "wrong recorded world identity"
            status[verdict] += 1
            for row in origins[key]:
                groups[row["namespace"]][verdict] += 1
                families[row["family"]][verdict] += 1
                writer.writerow((row["namespace"], row["case"], row["sha256"], key,
                                 task["mode"], task["route"], task["fps"], verdict, reason))
        for row in unresolved:
            groups[row["namespace"]]["unknown"] += 1
            writer.writerow((row["namespace"], row["case"], "", "", "", "", "", "unknown", row["reason"]))
    report.with_suffix(".partial").replace(report)
    incomplete = bool(missing or extra or status["unknown"] or
                      any(not families[g] for g in ("Microsoft", "4G", "5G")))
    simulated = "unknown" if incomplete else verdict(status)
    mandatory = {g: verdict(families[g]) for g in ("Microsoft", "4G", "5G")}
    full = "unknown" if incomplete or unresolved else simulated
    summary = dict(seal=seal, revision=meta["revision"], tasks=len(tasks), results=status,
                   missing=sorted(missing), unexpected=sorted(extra), unresolved=len(unresolved),
                   groups=groups, families=families, coverage=sha(report),
                   simulation=simulated, mandatory=mandatory, release=full,
                   independent=[dict(row, status="unknown") for row in unresolved])
    pending = out / "summary.partial"
    pending.write_text(canonical(summary) + "\n", encoding="utf-8")
    pending.replace(out / "summary.json")
    print(canonical(dict(simulation=simulated, mandatory=mandatory, release=full, results=status,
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
