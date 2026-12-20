"""Pack synthetic batch evidence only. Reopen it without Rust or running a simulation."""
from argparse import ArgumentParser
from hashlib import sha256
from pathlib import Path
import csv
import io
import lzma
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from readout import COUNTS, VERSIONS, write  # noqa: E402

FILES = ("arrivals.csv", "debug.csv", "encode.log", "features.csv", "feedback.csv",
         "frames.csv", "freshness.csv", "measures.csv", "opportunities.csv", "pacing.csv",
         "phases.txt", "result.csv", "trace.txt")


def add(tar, path, data):
    entry = tarfile.TarInfo(path)
    entry.size = len(data)
    tar.addfile(entry, io.BytesIO(data))


def pack(root, out, suite):
    out.mkdir(exist_ok=True, parents=True)
    dirs = [root / v / suite for v in VERSIONS]
    ids = [{p.parent.name for p in d.glob("*/result.csv")} for d in dirs]
    if ids[0] != ids[1] or len(ids[0]) != COUNTS[suite]:
        raise ValueError(f"unpaired runs for {suite}")
    keys = sorted(ids[0])
    manifest, stats, internal = [], [], []
    for i in range(0, len(keys), 24):
        name = f"{suite}-{i//24+1:02d}.tar.xz"
        with tarfile.open(out / name, "x:xz", preset=9 | lzma.PRESET_EXTREME) as tar:
            for key in keys[i:i+24]:
                cache = {}
                for version in VERSIONS:
                    folder = root / version / suite / key
                    with (folder / "result.csv").open(encoding="utf-8") as f:
                        meta, = csv.DictReader(f)
                    if meta["world_hash"] != key or meta["error"]:
                        raise ValueError(folder)
                    stats.append({"version":version, **meta})
                    for file in FILES:
                        data = (folder / file).read_bytes()
                        h = sha256(data).hexdigest()
                        rel = f"{version}/{suite}/{key}/{file}"
                        if (file, h) not in cache:
                            add(tar, rel, data)
                            cache[file, h] = rel
                        manifest.append(dict(pack=name, path=rel, stored=cache[file, h], sha256=h))
                    # Record the gzip wrapper here. network.py archives the CSV separately.
                    trace = (folder / "network.csv.gz").read_bytes()
                    internal.append(dict(version=version, world=key, size=len(trace),
                                         sha256=sha256(trace).hexdigest()))
    write(out / f"{suite}.index.csv", manifest)
    write(out / f"{suite}.runs.csv", stats)
    write(out / f"{suite}.local-hashes.csv", internal)


def restore(source, target, suite, world=None):
    with (source / f"{suite}.index.csv").open(encoding="utf-8") as f:
        records = list(csv.DictReader(f))
    expected = set()
    for row in records:
        items = row["path"].split("/")
        if len(items) != 4:
            raise ValueError(items)
        rev, group, key, name = items
        if (rev not in VERSIONS or group != suite or len(key) != 16 or
                any(s not in "0123456789abcdef" for s in key) or name not in FILES or
                row["path"] in expected or Path(row["pack"]).name != row["pack"]):
            raise ValueError(row)
        expected.add(row["path"])
    if len(expected) != 2 * COUNTS[suite] * len(FILES):
        raise ValueError("incomplete manifest")
    selection = [r for r in records if not world or r["path"].split("/")[2] == world]
    if world and len(selection) != len(VERSIONS) * len(FILES):
        raise ValueError("unknown or incomplete world")
    for archive in sorted({r["pack"] for r in selection}):
        wanted = [r for r in records if r["pack"] == archive]
        if any(r["stored"] not in expected for r in wanted):
            raise ValueError(archive)
        members = {}
        with tarfile.open(source / archive, "r|xz") as tar:
            for item in tar:
                if not item.isfile() or item.name not in expected or item.name in members:
                    raise ValueError(item.name)
                members[item.name] = tar.extractfile(item).read()
        if set(members) != {r["stored"] for r in wanted}:
            raise ValueError(archive)
        for r in wanted:
            if world and r["path"].split("/")[2] != world:
                continue
            data = members[r["stored"]]
            if sha256(data).hexdigest() != r["sha256"]:
                raise ValueError(r["path"])
            path = target / r["path"]
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as f:
                f.write(data)


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("operation", choices=["pack", "restore"])
    cli.add_argument("source", type=Path)
    cli.add_argument("target", type=Path)
    cli.add_argument("--suite", choices=sorted(COUNTS))
    cli.add_argument("--world")
    args = cli.parse_args()
    if args.operation == "restore" and args.target.exists():
        cli.error("restore to a new directory")
    if args.world and (not args.suite or args.operation != "restore"):
        cli.error("use --world with --suite when restoring")
    for suite in [args.suite] if args.suite else COUNTS:
        if args.operation == "pack":
            pack(args.source, args.target, suite)
        else:
            restore(args.source, args.target, suite, args.world)
        print(suite, 1 if args.world else COUNTS[suite], "pairs verified", flush=True)
