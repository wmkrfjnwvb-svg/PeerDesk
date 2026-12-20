"""Validate a checkout of this evidence. Never build or run PeerDesk."""
import argparse
import csv
from hashlib import sha256
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
TABLES = ("actions", "cadence", "paired", "sessions", "summary", "switches")


def digest(path):
    h = sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_files():
    listed = set()
    for row in (HERE / "SHA256SUMS").read_text("utf-8").splitlines():
        expected, name = row.split("  ", 1)
        path = (HERE / name).resolve()
        if not path.is_relative_to(HERE) or path in listed or digest(path) != expected:
            raise SystemExit(f"Bad checksum or duplicate path: {name}")
        listed.add(path)
    for folder, suffix, n in [("logs", ".tar.xz", 13), ("network", ".tar.zst", 49)]:
        if sum(p.parent == HERE / folder and p.name.endswith(suffix) for p in listed) != n:
            raise SystemExit(f"Incomplete archive list for {folder}")
    for table in TABLES:
        if HERE / "results" / f"{table}.csv" not in listed:
            raise SystemExit(f"Missing table: {table}")
    print(f"SHA-256 OK: {len(listed)} files, 62 shards", flush=True)


def verify_keys():
    def read(path):
        with (HERE / path).open(encoding="utf-8", newline="") as f:
            return list(csv.DictReader(f))

    sessions = read("results/sessions.csv")
    keys = {(r["version"], r["suite"], r["world"]) for r in sessions}
    if len(sessions) != 568 or len(keys) != 568:
        raise SystemExit("Expected 568 unique runs")
    inputs = {"ms144":144, "office20":20, "pop94":94, "ideal":22, "decode":4}
    for suite, count in inputs.items():
        runs = read(f"logs/{suite}.runs.csv")
        functions = read(f"network/{suite}.csv")
        frames = read(f"logs/{suite}.index.csv")
        expected = {k for k in keys if k[1] == suite}
        if not (len(expected) == len(runs) == len(functions) == 2 * count
                and len(frames) == len({r["path"] for r in frames}) == 2 * count * 13
                and {(r["version"], suite, r["world_hash"]) for r in runs} == expected
                and {(r["version"], suite, r["world"]) for r in functions} == expected
                and {tuple(r["path"].split("/")[:3]) for r in frames} == expected
                and all((HERE / "logs" / r["pack"]).is_file() for r in frames)
                and all((HERE / "network" / r["archive"]).is_file() for r in functions)):
            raise SystemExit(f"Inconsistent world IDs or shard index in {suite}")
    print("Indexes OK: 568 runs, 7,384 per-run files, 568 function traces", flush=True)


def run(script, *args):
    subprocess.run([sys.executable, "-IB", HERE / script, *args], check=True)


def rebuild():
    with TemporaryDirectory() as scratch:
        raw, out = Path(scratch) / "raw", Path(scratch) / "out"
        run("test_readout.py")
        run("archive.py", "restore", HERE / "logs", raw)
        run("readout.py", raw, out)
        run("cadence.py", raw, out)
        for name in TABLES:
            path = f"{name}.csv"
            if (out / path).read_bytes() != (HERE / "results" / path).read_bytes():
                raise SystemExit(f"Rebuilt table differs: {path}")
    print("All six tables match byte for byte.", flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--rebuild", action="store_true", help="recompute the six CSVs in a temporary directory")
    cli.add_argument("--network", action="store_true", help="check all decoded network CSVs using zstd")
    args = cli.parse_args()
    verify_files()
    verify_keys()
    if args.rebuild:
        rebuild()
    if args.network:
        run("network.py", "verify", HERE / "network")
