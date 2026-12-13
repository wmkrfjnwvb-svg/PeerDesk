#!/usr/bin/env python3
"""Diagnose one first-flight arm on the 75 fixed MMSys startup worlds.

CSV to stdout, counts by catalog band and network kind to stderr.
Ideal fluid service only. This does not predict real link capacity or replace a gate.
"""
import argparse
import csv
from decimal import Decimal
import hashlib
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace

GEN = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("mmsys_worlds.py"))))
INDEX = Path(__file__).resolve().parents[1] / "crates/e2e/bench/mmsys-startup/worlds.csv"
# Measured single-frame payload, 1440x900 seed 1. No datagram headers, FEC or retries.
IDR_BYTES = {
    # The fixed verified_first_picture recording includes a six-byte frame header.
    "verified": 227436,
    # Same main-profile IDR, row index and frame header. Only pacing and repair timing vary.
    **dict.fromkeys(("arrival-rows", "short-rows", "arrival-progress", "short-progress",
                     "calibrated-rows", "calibrated-wide", "bounded-progress", "fresh-progress"), 43571),
    "prefix24": 239412,
    "cabac25": 204580,
    **dict.fromkeys(("cabac24", "retry24", "guard24", "wire24", "paced24", "cold24", "stall24"), 214605),
}
FIXED = dict(seed="1", codec="h264", width="1440", height="900", phase="1", phase_count="1",
             action="idle", requested_source_fps="30", source_frames="300", duration_us="9999900")
PICTURE = "first_picture_ms first_shown_psnr sharp_ms blurry_ms".split()
COUNTS = "passed missing insufficient failed_short failed_with_room".split()


def capacity(links, start_us, end_us):
    """Sum bps * microseconds over [start, end). Ignore loss, floor to bytes once."""
    area = 0
    for i, (at_ms, rate, _) in enumerate(links):
        if at_ms * 1000 >= end_us:
            break
        until = links[i + 1][0] * 1000 if i + 1 < len(links) else end_us
        area += rate * max(0, min(until, end_us) - max(at_ms * 1000, start_us))
    return area // 8_000_000


def indexed(path, key, fields):
    result = {}
    for row in GEN.columns(path, key + " " + fields):
        name = row[key]
        if not name or name in result:
            raise ValueError(f"{path}: empty or duplicate {key} {name!r}")
        result[name] = row
    return result


def worlds(manifest):
    """Bind the simulator's BLAKE3 names to the exact bytes using a reviewed SHA-256 index."""
    pins = indexed(INDEX, "case", "world_hash world_sha256")
    cases = indexed(GEN.CATALOG / "cases.csv", "case", "split kind band")
    plan = indexed(manifest, "capacity_case", "name file source loss_case split workload")
    if len(pins) != 75 or pins.keys() != plan.keys() or pins.keys() != cases.keys():
        raise ValueError("need the complete fixed 75-world development manifest")
    links = GEN.profiles(GEN.CATALOG, GEN.cases(GEN.CATALOG), set(pins), 10_000)
    for case, pin in pins.items():
        meta = cases[case]
        net = GEN.Network(case, "mmsys24", case, case, "dev", links[case])
        expected, text = GEN.world(net, 30, (1440, 900), 180, 1, "startup", 150000, 30000000, None, 10)
        if meta["split"] != "dev" or plan[case] != {k: str(v) for k, v in expected.items()}:
            raise ValueError(f"{case}: wrong manifest, workload or link pairing")
        raw = (manifest.parent / expected["file"]).read_bytes()
        if raw != text.encode("ascii") or hashlib.sha256(raw).hexdigest() != pin["world_sha256"]:
            raise ValueError(f"{case}: world bytes differ from the fixed trace")
        yield expected["name"], pin["world_hash"], meta, net.links


def measurement(row, arm, world_hash, deadline_ms):
    name = row["name"]
    if (row["first_flight"] != arm or row["world_hash"] != world_hash
            or any(row[k] != v for k, v in FIXED.items())
            or any(k in row for k in ("target_fps", "quality", "usage_mode", "sender_fps"))):
        raise ValueError(f"{name}: different arm, hash or source")
    frames = GEN.number(row["frames_shown"], name + " frames", 0, 300)
    bad = GEN.number(row["session_bad"], name + " bad", 0, 2**32 - 1)
    if frames == 0:
        if any(row[k] != "NA" for k in PICTURE):
            raise ValueError(f"{name}: missing frame with populated picture metrics")
        return False, True
    if any(not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", row[k]) for k in PICTURE):
        raise ValueError(f"{name}: missing or invalid first IDR measurement")
    first, db, sharp, blurry = (Decimal(row[k]) for k in PICTURE)
    duration_ms = Decimal(row["duration_us"]) / 1000
    if not (0 < first <= sharp <= duration_ms and 0 < db <= 99 and blurry <= duration_ms):
        raise ValueError(f"{name}: inconsistent first IDR measurement")
    passed = first <= deadline_ms and db >= 38 and first == sharp and blurry < 500 and bad == 0
    return passed, False


def analyze(args):
    required = [*FIXED, *PICTURE, "world_hash", "first_flight", "frames_shown", "session_bad"]
    results = indexed(args.metrics, "name", " ".join(required))
    size = IDR_BYTES[args.arm]
    for name, world_hash, case, links in worlds(args.manifest):
        if name not in results:
            raise ValueError(f"missing measurement for {name}")
        row = results.pop(name)
        passed, missing = measurement(row, args.arm, world_hash, args.deadline_ms)
        service = capacity(links, args.encode_us, args.deadline_ms * 1000 - args.one_way_us)
        short = service < size
        yield dict(case=case["case"], world_hash=world_hash, name=name, first_flight=args.arm,
                   band=case["band"], kind=case["kind"], deadline_ms=args.deadline_ms,
                   assumed_encode_us=args.encode_us, assumed_one_way_us=args.one_way_us,
                   idr_bytes=size, service_bytes=service, margin_bytes=service - size,
                   **{k: row[k] for k in ["frames_shown", *PICTURE, "session_bad"]},
                   passed=int(passed), missing=int(missing), insufficient=int(short),
                   failed_short=int(not passed and short), failed_with_room=int(not passed and not short))
    if results:
        raise ValueError(f"extra worlds: {sorted(results)}")


def report(rows):
    for axis in ("all", "band", "kind"):
        for value in sorted({r.get(axis, "all") for r in rows}):
            group = [r for r in rows if r.get(axis, "all") == value]
            counts = " ".join(f"{key}={sum(r[key] for r in group)}" for key in COUNTS)
            print(f"{axis}={value} n={len(group)} {counts}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metrics", type=Path)
    parser.add_argument("--manifest", type=Path, required=True, help="manifest beside the 75 .world files")
    parser.add_argument("--arm", required=True, choices=IDR_BYTES)
    parser.add_argument("--deadline-ms", type=int, default=3000)
    parser.add_argument("--encode-us", type=int, default=0, help="assumed delay before service begins")
    parser.add_argument("--one-way-us", type=int, default=0, help="assumed fixed propagation after service")
    args = parser.parse_args()
    if not 1 <= args.deadline_ms <= 9999 or min(args.encode_us, args.one_way_us) < 0:
        parser.error("deadline must lie inside the observed phase and delays must be nonnegative")
    try:
        rows = list(analyze(args))  # Validate everything before emitting any result.
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
    writer = csv.DictWriter(sys.stdout, rows[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    report(rows)


if __name__ == "__main__":
    main()
