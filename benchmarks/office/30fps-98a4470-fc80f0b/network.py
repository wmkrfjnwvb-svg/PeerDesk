"""Lossless network.csv archive, including elapsed_ns. Requires the zstd CLI."""
import argparse
import csv
import gzip
from hashlib import sha256
import io
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from archive import add, COUNTS, VERSIONS  # noqa: E402

HEADER = b"trace_id,step,at_us,elapsed_ns,phase,call_id,parent_id,function,frame_id,media_seq,feedback_seq,detail\n"
CHUNK = 6


def split(raw):
    # Strip variable wall-clock fields before comparing the two simulator logs.
    # For unfamiliar records, store the original CSV unmodified.
    if not raw.startswith(HEADER):
        return raw, b""
    lines = io.BytesIO(raw)
    lines.readline()
    stable = bytearray()
    elapsed = bytearray()
    prefix = None
    previous = 0
    for i, line in enumerate(lines, 1):
        parts = line.split(b",", 4)
        if len(parts) != 5:
            return raw, b""
        key, step, at, wall, detail = parts
        if prefix is None:
            prefix = key
            stable.extend(key + b"\n")
        if (key != prefix or step != str(i).encode() or not wall.isdigit()
                or wall != str(int(wall)).encode() or not line.endswith(b"\n")):
            return raw, b""
        now = int(wall)
        elapsed.extend(str(now - previous).encode() + b"\n")
        previous = now
        stable.extend(at + b"," + detail)
    return (bytes(stable), bytes(elapsed)) if elapsed else (raw, b"")


def combine(stable, elapsed):
    if not elapsed:
        return stable
    source = io.BytesIO(stable)
    key = source.readline().removesuffix(b"\n")
    raw = bytearray(HEADER)
    clock = 0
    for i, (row, delta) in enumerate(zip(source, io.BytesIO(elapsed), strict=True), 1):
        clock += int(delta)
        at, detail = row.split(b",", 1)
        raw.extend(b",".join((key, str(i).encode(), at, str(clock).encode(), detail)))
    return bytes(raw)


def pack(root, directory, suite):
    directory.mkdir(exist_ok=True, parents=True)
    worlds = sorted(p.parent.name for p in (root / "v1" / suite).glob("*/result.csv"))
    if len(worlds) != COUNTS[suite]:
        raise ValueError(suite)

    def shard(start):
        entries = []
        archive = f"{suite}-{1+start//CHUNK:02d}.tar.zst"
        with (directory / archive).open("xb") as dest, subprocess.Popen(
                ["zstd", "-q", "-18", "--long=26", "-T2", "-c"], stdin=subprocess.PIPE,
                stdout=dest) as codec:
            with tarfile.open(fileobj=codec.stdin, mode="w|") as tar:
                for world in worlds[start:start+CHUNK]:
                    shared = {}
                    for rev in VERSIONS:
                        path = root / rev / suite / world / "network.csv.gz"
                        raw = gzip.decompress(path.read_bytes())
                        body, clock = split(raw)
                        prefix = f"{rev}/{world}"
                        h = sha256(body).hexdigest()
                        if h not in shared:
                            add(tar, prefix + ".data", body)
                            shared[h] = prefix + ".data"
                        add(tar, prefix + ".ns", clock)
                        entries.append((archive, rev, world, shared[h], len(raw), sha256(raw).hexdigest()))
            codec.stdin.close()
            if codec.wait():
                raise ValueError(archive)
        print(archive, (directory / archive).stat().st_size, flush=True)
        return entries

    with ThreadPoolExecutor(max_workers=3) as pool:
        rows = [entry for chunk in pool.map(shard, range(0, len(worlds), CHUNK)) for entry in chunk]
    with (directory / f"{suite}.csv").open("x", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow(("archive", "version", "world", "data", "bytes", "csv_sha256"))
        writer.writerows(rows)


def restore(directory, target, suite, world_id=None):
    with (directory / f"{suite}.csv").open(encoding="utf-8") as f:
        records = list(csv.DictReader(f))
    if len(records) != 2 * COUNTS[suite]:
        raise ValueError("incomplete network records")
    if world_id:
        records = [r for r in records if r["world"] == world_id]
        if len(records) != 2:
            raise ValueError("unknown world")
    seen = set()
    for archive in sorted({r["archive"] for r in records}):
        if Path(archive).name != archive or not archive.startswith(suite+"-"):
            raise ValueError(archive)
        with (directory / archive).open("rb") as stream, subprocess.Popen(
                ["zstd", "-dc", "--long=26"], stdin=stream, stdout=subprocess.PIPE) as codec:
            with tarfile.open(fileobj=codec.stdout, mode="r|") as tar:
                data = {p.name: tar.extractfile(p).read() for p in tar if p.isfile()}
            codec.stdout.read()
            if codec.wait():
                raise ValueError(archive)
        for r in records:
            if r["archive"] != archive:
                continue
            rev, world = r["version"], r["world"]
            if (rev not in VERSIONS or len(world) != 16 or any(c not in "0123456789abcdef" for c in world)
                    or (rev, world) in seen):
                raise ValueError(r)
            seen.add((rev, world))
            raw = combine(data[r["data"]], data[f"{rev}/{world}.ns"])
            if len(raw) != int(r["bytes"]) or sha256(raw).hexdigest() != r["csv_sha256"]:
                raise ValueError(r)
            if target is not None:
                out = target / rev / suite / world / "network.csv"
                out.parent.mkdir(parents=True, exist_ok=True)
                with out.open("xb") as f:
                    f.write(raw)
    print(suite, len(seen), "CSVs verified", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("operation", choices=["pack", "verify", "restore"])
    p.add_argument("source", type=Path)
    p.add_argument("target", type=Path, nargs="?")
    p.add_argument("--suite", choices=list(COUNTS))
    p.add_argument("--world")
    args = p.parse_args()
    if args.operation != "verify" and not args.target:
        p.error("target required")
    if args.world and (not args.suite or args.operation == "pack"):
        p.error("use --world with --suite when verifying or restoring")
    for group in [args.suite] if args.suite else COUNTS:
        if args.operation == "pack":
            pack(args.source, args.target, group)
        else:
            restore(args.source, args.target if args.operation == "restore" else None, group, args.world)
