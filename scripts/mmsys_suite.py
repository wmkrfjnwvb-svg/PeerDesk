#!/usr/bin/env python3
"""Rebuild the 130-world desktop suite offline, optionally measure it and compare runs."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
GENERATE = HERE / "mmsys_worlds.py"
COMPARE = HERE / "compare_desktop_metrics.py"
# SHA-256 over ordered (filename, NUL, binary SHA-256) pairs, manifest last.
# Frozen from the original exports. A new suite needs its own identity.
LANES = {
    "wan": (
        "5760763eebfe39f36a26c85f70bb95f6dff1b655cb4984b6e94984dbfdd6fe88",
        "--cases all --workload startup --rtt-ms 180 --sizes 1440x900 "
        "--seconds 10 --fps 30 --encode-us 150000",
    ),
    "office": (
        "b545c7248e0735f123b13b3d5b9d8b41ea1ab6e3e06c014729aff13a9562f8e7",
        "--cases ms24-00098,ms24-04694,ms24-02523,ms24-01214 --mix ms24-00098+ms24-07984 "
        "--workload office --rtt-ms 50,180 --seconds 16 --fps 30,60",
    ),
    "fps": (
        "0850c4202d0aacaa65c91b89b378a8f5faa67c579c2f5c439eee55fb94288811",
        "--cases ms24-01214,ms24-00098 --pressure-mbps 20,50,100,300,1000 "
        "--workload motion --rtt-ms 50 --sizes 1280x720 --seconds 4 --fps 30,60,144,240,360",
    ),
}


def verify(folder):
    digest = hashlib.sha256()
    for path in sorted(folder.glob("*.world")) + [folder / "manifest.csv"]:
        digest.update(path.name.encode("ascii") + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    if digest.hexdigest() != LANES[folder.name][0]:
        raise ValueError(f"{folder.name} differs from the frozen inputs")


def generate(out):
    out.mkdir(parents=True)
    for lane, (_, options) in LANES.items():
        folder = out / lane
        subprocess.run([sys.executable, "-I", GENERATE, "--out", folder, *options.split()], check=True)
        verify(folder)


def measure(folder, metrics):
    target = folder.with_suffix(".csv")
    with TemporaryDirectory(dir=folder.parent) as temp:
        partial = Path(temp) / target.name
        with partial.open("xb") as output:
            subprocess.run([metrics, *sorted(folder.glob("*.world"))], stdout=output, check=True)
        partial.rename(target)


def compare(out, baseline):
    status = 0
    for lane in LANES:
        command = [sys.executable, "-I", COMPARE, baseline / f"{lane}.csv", out / f"{lane}.csv",
                   "--manifest", out / lane / "manifest.csv", "--explain"]
        if lane == "wan":
            command.append("--startup")
        print(f"Checking {lane}", flush=True)
        code = subprocess.run(command, check=False).returncode
        status = max(status, code if code in (0, 1) else 2)
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="new directory, never reused")
    parser.add_argument("--metrics", type=Path, help="path to the built desktop_metrics executable")
    parser.add_argument("--against", type=Path, help="previous measured suite directory")
    args = parser.parse_args()
    if args.against and not args.metrics:
        parser.error("--against requires --metrics")
    if args.against:
        if args.against.resolve() == args.out.resolve():
            parser.error("previous and new measurements must be in different directories")
        for lane in LANES:
            if not (args.against / f"{lane}.csv").is_file():
                parser.error(f"previous run is missing {lane}.csv")
    try:
        generate(args.out)
        if args.metrics:
            for lane in LANES:
                measure(args.out / lane, args.metrics.resolve())
        if args.against:
            return compare(args.out, args.against)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print("Suite ready. No comparison requested.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
