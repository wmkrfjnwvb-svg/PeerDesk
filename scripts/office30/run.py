"""Generate, run or reuse office archives, verify identity, and apply the paired gate."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys

import compare
import seeds
import stress


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def generate(root, suite, fixed, names=()):
    (seeds if suite == "history" else stress).generate(root)
    manifest = root / "manifest.csv"
    with manifest.open(encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    with (Path(__file__).parent / "seeds/worlds.csv").open(encoding="utf-8") as f:
        index = {r["name"]: r for r in csv.DictReader(f)}
    cases, keep = {}, []
    for row in rows:
        name = row["name"]
        path = root / "worlds" / (name + ".world")
        expected = index[name]
        if not sha(path) == row["sha256"] == expected["sha256"]:
            raise ValueError(f"{name}: world input differs from recorded seed")
        slow = "\ndecode_time fixed/" in path.read_text(encoding="ascii")
        if (fixed and not slow) or (names and name not in names):
            continue
        cases[expected["world_hash"]] = (name, slow, path)
        keep.append(row)
    if not keep or len(cases) != len(keep):
        raise ValueError("empty or duplicate scenario")
    if set(names) - {row["name"] for row in keep}:
        raise ValueError("unknown or excluded case")
    if fixed or names:
        manifest = root / "selected.csv"
        with manifest.open("x", encoding="utf-8", newline="") as f:
            out = csv.DictWriter(f, keep[0].keys(), lineterminator="\n")
            out.writeheader()
            out.writerows(keep)
    return manifest, cases


def verify(archive, cases, office, virtual):
    paths = compare.archive(archive)
    if paths.keys() != cases.keys():
        raise ValueError(f"{archive}: unexpected or missing world {paths.keys() ^ cases.keys()}")
    for world, directory in paths.items():
        for marker, enabled in (("office30", office), ("virtual-decode", virtual)):
            path = directory / (marker + ".txt")
            if path.exists() != enabled or (enabled and path.read_text().strip() != marker + "=1"):
                raise ValueError(f"{directory}: wrong {marker} mode")
        temporal = directory / "temporal.txt"
        if temporal.read_text().strip() != f"temporal={int(not cases[world][1])}":
            raise ValueError(f"{directory}: wrong temporal mode")
        meta, = compare.read(directory / "result.csv")
        if meta["world_hash"] != world or meta["name"] != cases[world][0] or meta["error"]:
            raise ValueError(f"{directory}: wrong world identity or failed simulation")
    return {world: sha(path / "result.csv") for world, path in sorted(paths.items())}


def execute(binary, archive, cases, office, virtual, jobs, timeout):
    archive.mkdir()
    options = (["--office30"] if office else []) + (["--virtual-decode"] if virtual else [])
    for group, slow in (("normal", False), ("slow", True)):
        inputs = sorted(path for _, fixed, path in cases.values() if fixed == slow)
        if inputs:
            # v1 does not combine --temporal and a fixed decoder queue.
            flags = [] if slow else ["--temporal"]
            cmd = [binary.resolve(), *options, *flags, "--jobs", str(1 if slow else jobs),
                   "--archive", archive / group, "--out", archive / (group + ".csv"), *inputs]
            with (archive / (group + ".log")).open("xb") as log:
                subprocess.run(cmd, check=True, stdout=log, stderr=subprocess.STDOUT,
                               timeout=timeout)
            # Old batch builds omit this marker. Record the actual command flags only
            # for archives just generated here, never infer them on a reused archive.
            for directory in (archive / group).iterdir():
                if directory.is_dir() and not (directory / "temporal.txt").exists():
                    (directory / "temporal.txt").write_text(f"temporal={int(not slow)}\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--suite", choices=["history", "stress"], default="history")
    parser.add_argument("--fixed-only", action="store_true", help="only fixed service decoder cases")
    parser.add_argument("--virtual-decode", action="store_true", help="both binaries must support it")
    parser.add_argument("--require-30", action="store_true")
    parser.add_argument("--case", action="append", default=[], help="preselect names before running")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=int, default=1800, help="seconds per batch group")
    for side in compare.SIDES:
        group = parser.add_mutually_exclusive_group(required=True)
        group.add_argument("--" + side, type=Path, help="compiled batch example")
        group.add_argument("--" + side + "-archive", type=Path, help="reuse existing batch traces")
        parser.add_argument("--" + side + "-id", required=True, help="source revision of this build")
    args = parser.parse_args(argv)
    if args.jobs < 1 or args.timeout < 1:
        parser.error("jobs and timeout must be positive")
    try:
        args.out.mkdir(parents=True)
        manifest, cases = generate(args.out / "input", args.suite, args.fixed_only, args.case)
        metadata = dict(suite=args.suite, manifest_sha256=sha(manifest), virtual_decode=args.virtual_decode)
        options = ["--manifest", str(manifest), "--out", str(args.out / "report"), "--gate"]
        for side in compare.SIDES:
            binary = getattr(args, side)
            archive = getattr(args, side + "_archive") or args.out / side
            office = side == "candidate"
            if binary:
                execute(binary, archive, cases, office, args.virtual_decode, args.jobs, args.timeout)
            hashes = verify(archive, cases, office, args.virtual_decode)
            metadata[side] = dict(source=getattr(args, side + "_id"), office30=office,
                                  executable_sha256=sha(binary) if binary else None, results=hashes)
            options.extend(["--" + side, str(archive)])
        (args.out / "run.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
        return compare.main(options + (["--require-30"] if args.require_30 else []))
    except (OSError, KeyError, csv.Error, ValueError, subprocess.SubprocessError) as e:
        parser.error(str(e))


if __name__ == "__main__":
    sys.exit(main())
