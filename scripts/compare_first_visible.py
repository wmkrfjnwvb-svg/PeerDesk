#!/usr/bin/env python3
"""Pair desktop_metrics --first-visible rows against a frozen ms144 world set.

Exit 0 only for the first-picture subcheck, 1 on regression or gate failure,
2 on invalid evidence, 3 for --prefix (--until-first diagnostics only).
"""
import argparse
import csv
from decimal import Decimal
import hashlib
from pathlib import Path
import re
import runpy
import sys

ROWS = runpy.run_path(str(Path(__file__).with_name("compare_desktop_metrics.py")))["rows"]
BENCH = Path(__file__).resolve().parents[1] / "crates/e2e/bench/ms144"
# SHA-256 over sorted (16 ASCII BLAKE3 hex digits, binary SHA-256 of original bytes).
# This also protects runs reading directly from the reference directory.
PIN = "7b7b01862d1f19515463b6d54852d258b21d181ff48bfba8ccacbc54fe826b23"
EXPERIMENTS = set(("prefix24 cabac24 cabac25 retry24 guard24 wire24 paced24 cold24 stall24 "
                   "arrival-rows short-rows arrival-progress short-progress arrival-ramp "
                   "calibrated-rows calibrated-wide bounded-progress fresh-progress "
                   "verified-ramp verified-layer arrival28 carry25 carry27 carry28 carry29 "
                   "palette25 palette27 palette28 palette29").split())
IDENTITY = "world_hash name seed codec width height".split()
TIMES = "frame_id captured_us displayed_us last_change_us".split()
PSNR = ["capture_psnr", "current_psnr"]
METRICS = ["displayed_us", *PSNR]
FLAGS = ["stale", "below_36", "timeout_3s", "clear_500ms", "clear_1s"]


def world_set(directory):
    references = {}
    digest = hashlib.sha256()
    for row, where in sorted(ROWS(BENCH / "baseline.csv", {"world_hash", "name", "seed", "codec"}),
                             key=lambda item: item[0]["world_hash"]):
        key = row["world_hash"]
        if key in references or not re.fullmatch("[0-9a-f]{16}", key):
            raise ValueError(f"{where} invalid or duplicate world hash")
        raw = (BENCH / "worlds" / f"{key}.world").read_bytes()
        references[key] = raw, row
        digest.update(key.encode("ascii"))
        digest.update(hashlib.sha256(raw).digest())
    if digest.hexdigest() != PIN:
        raise ValueError("ms144 frozen reference changed")
    selected = {}
    for path in sorted(directory.glob("*.world")):
        key = path.stem
        if key not in references or path.read_bytes() != references[key][0]:
            raise ValueError(f"{path} unknown or modified world")
        raw, baseline = references[key]
        source = dict(line.split(" ", 1) for line in raw.decode().splitlines() if line and line[0] != "#")
        if any(source[k] != baseline[k] for k in ("name", "seed", "codec")) or source["codec"] != "h264":
            raise ValueError(f"{path} inconsistent ms144 baseline")
        selected[key] = dict(source, world_hash=key)
    if not selected:
        raise ValueError(f"{directory} no .world inputs")
    return selected


def source_clock(source):
    """All pinned ms144 seeds share the same workload. Mirror content.rs Desk::step."""
    interval = 1_000_000 // int(source["fps"])
    changes = []
    last = 0
    popup = False
    for i in range(int(source["phases"])):
        action, frames = source[f"phase.{i}"].split()
        for _ in range(int(frames.removeprefix("frames="))):
            tick = len(changes)
            if action == "action=switching":
                moved = not popup
                popup = True
            elif action == "action=typing":
                moved = (tick + 1) % 3 == 0
            else:
                moved = action != "action=idle"
            if moved:
                last = tick * interval
            changes.append(last)
    return interval, changes


def arm_fields(arm, prefix):
    if not prefix and arm == "unlabelled":
        return {}
    experiment = arm if prefix else arm.removeprefix("fluid-")
    if experiment not in EXPERIMENTS and (prefix or arm != "verified"):
        raise ValueError(f"invalid first_flight {arm!r} for this scope")
    return {"first_flight": arm}


def sample(row, where, clock, prefix):
    bad = "prefix_bad" if prefix else "session_bad"
    if row[bad] != "0":
        raise ValueError(f"{where} invalid or nonzero {bad}")
    for field in TIMES:
        if not re.fullmatch(r"0|[1-9][0-9]{0,19}", row[field]):
            raise ValueError(f"{where} missing or invalid {field}")
        row[field] = int(row[field])
    for field in PSNR:
        if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", row[field]) or not 0 < Decimal(row[field]) <= 99:
            raise ValueError(f"{where} missing or invalid {field}")
        row[field] = Decimal(row[field])
    interval, changes = clock
    capture, display = row["captured_us"], row["displayed_us"]
    if not (capture < display <= len(changes) * interval and capture % interval == 0
            and 1 <= row["frame_id"] <= 1 + capture // interval):
        raise ValueError(f"{where} invalid frame or display time")
    if prefix and row["until_us"] != str(display):
        raise ValueError(f"{where} prefix did not stop at display")
    # A decode can finish on a tick just before the source steps (session.rs on_boundary).
    if row["last_change_us"] not in changes[(display - 1) // interval:display // interval + 1]:
        raise ValueError(f"{where} last_change_us disagrees with desktop clock")
    stale = row["last_change_us"] > capture
    if not stale and row["capture_psnr"] != row["current_psnr"]:
        raise ValueError(f"{where} different PSNR for the same source pixels")
    clear = not stale and min(row[k] for k in PSNR) >= 38
    return dict(row, stale=int(stale), below_36=int(row["current_psnr"] < 36),
                timeout_3s=int(display > 3_000_000), clear_500ms=int(clear and display <= 500_000),
                clear_1s=int(clear and display <= 1_000_000))


def load(path, worlds, clock, arm, prefix):
    label = arm_fields(arm, prefix)
    scope = ["prefix_bad", "until_us"] if prefix else ["session_bad"]
    fields = {*IDENTITY, *TIMES, *PSNR, *scope, *label}
    result = {}
    for row, where in ROWS(path, fields):
        key = row["world_hash"]
        if key not in worlds or key in result:
            raise ValueError(f"{where} unknown or duplicate world {key}")
        if row.keys() != fields or any(row[k] != v for k, v in label.items()):
            raise ValueError(f"{where} unexpected columns or first_flight")
        for field in IDENTITY:
            if worlds[key][field] != row[field]:
                raise ValueError(f"{where} {key} mismatched {field}")
        result[key] = sample(row, f"{where} {key}", clock, prefix)
    if result.keys() != worlds.keys():
        raise ValueError(f"{path} missing world {min(worlds.keys() - result.keys())}")
    return result


def compare(old, new, prefix):
    pair = dict(scope="prefix-only" if prefix else "first-visible",
                **{k: old[k] for k in IDENTITY})
    for side, row in (("before", old), ("after", new)):
        pair[f"{side}_first_flight"] = row.get("first_flight", "unlabelled")
        for key in TIMES + PSNR + FLAGS:
            pair[f"{side}_{key}"] = row[key]
    for key in METRICS:
        pair[f"worse_{key}"] = int(new[key] > old[key] if key == "displayed_us" else new[key] < old[key])
    pair["regressed"] = int(any(pair[f"worse_{key}"] for key in METRICS))
    pair["failed"] = int(pair["regressed"] or not new["clear_1s"])
    return pair


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--before-arm", required=True, help="first_flight or unlabelled")
    parser.add_argument("--after-arm", required=True, help="first_flight or unlabelled")
    parser.add_argument("--worlds", required=True, type=Path, help="directory of expected ms144 .world files")
    parser.add_argument("--prefix", action="store_true", help="only accept labelled --until-first rows")
    args = parser.parse_args()
    try:
        if args.before_arm.startswith("fluid-") != args.after_arm.startswith("fluid-"):
            raise ValueError("different serialization models")
        worlds = world_set(args.worlds)
        clock = source_clock(next(iter(worlds.values())))
        before = load(args.baseline, worlds, clock, args.before_arm, args.prefix)
        after = load(args.candidate, worlds, clock, args.after_arm, args.prefix)
    except (OSError, ValueError, csv.Error) as exc:
        print(f"invalid evidence: {exc}", file=sys.stderr)
        return 2
    pairs = [compare(before[k], after[k], args.prefix) for k in worlds]
    writer = csv.DictWriter(sys.stdout, pairs[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(pairs)
    counts = [f"{side}_{key}" for side in ("before", "after") for key in FLAGS]
    counts.extend(f"worse_{key}" for key in METRICS)
    counts.extend(("regressed", "failed"))
    print(f"scope={pairs[0]['scope']} n={len(pairs)}",
          *(f"{k}={sum(p[k] for p in pairs)}" for k in counts), file=sys.stderr)
    return 3 if args.prefix else int(any(pair["failed"] for pair in pairs))


if __name__ == "__main__":
    sys.exit(main())
