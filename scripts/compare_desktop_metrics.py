#!/usr/bin/env python3
"""Compare desktop_metrics CSVs with zero tolerance per world, seed and phase.

Displayed FPS and PSNR must hold or rise. Delays, blur, freezes and traffic
must hold or fall independently. Sent datagram bps includes headers, repairs
and probes. It measures total traffic cost, not link capacity, useful payload
goodput or waste in isolation. No improvement offsets any regression.
First-flight experiments must use the same arm. For an explicit comparison
between startup arms, use mmsys_startup_compare.py.

Exit 0 on pass, 1 on a failed gate, 2 on incomplete or incomparable evidence.
"""

import argparse
import csv
from decimal import Decimal
import re
import sys


WORLD = "name codec width height phase_count requested_source_fps".split()
WORKLOAD = WORLD + "action source_frames duration_us".split()
SESSION = "first_picture_ms first_shown_psnr".split()
HIGHER = "displayed_fps first_shown_psnr shown_psnr_p10 shown_psnr_p50 end_psnr".split()
LOWER = ("first_picture_ms sharp_ms blurry_ms capture_to_display_p50_ms "
         "capture_to_display_p95_ms max_wait_ms freezes sent_datagram_bps").split()
INTEGER_BITS = {
    "width": 16, "height": 16, "frames_shown": 32, "freezes": 32, "session_bad": 32,
    "requested_source_fps": 32, "source_frames": 32, "phase": 64, "phase_count": 64,
    "duration_us": 64, "seed": 64, "sent_datagram_bytes": 64,
}
FIELDS = set(WORKLOAD + HIGHER + LOWER + ["world_hash"]).union(INTEGER_BITS)
SETTINGS = ("target_fps", "quality", "usage_mode")
ACTIONS = "idle typing scrolling dragging switching video pointer".split()


def rows(path, required):
    with open(path, encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, strict=True)
        fields = reader.fieldnames or []
        if len(fields) != len(set(fields)) or not required.issubset(fields):
            raise ValueError(f"{path} duplicate columns or missing {sorted(required.difference(fields))}")
        for row in reader:
            if None in row or None in row.values() or not row["name"].strip():
                raise ValueError(f"{path} malformed row {reader.line_num}")
            yield row, f"{path} line {reader.line_num}"


def desktop(row, where):
    fields = (*SETTINGS, "sender_fps")
    if not any(k in row for k in fields):
        return None  # Historical CSV without desktop settings.
    target, quality, mode, sender = (row.get(k) for k in fields)
    if (target not in ("auto", "30", "60", "144", "240", "360") or
            quality not in ("auto", "smooth", "hd", "ultra", "original") or
            mode not in ("everyday", "design")):
        raise ValueError(f"{where} incomplete or invalid desktop settings")
    expected = "30" if mode == "design" else ("60" if target == "auto" else target)
    if sender != expected:
        raise ValueError(f"{where} inconsistent sender_fps")
    return target, quality, mode, sender


def parse(row, where):
    # The experiment override is chosen after loading the world, outside its hash.
    arm = row.get("first_flight")
    if arm is not None and not arm.strip():
        raise ValueError(f"{where} missing first_flight")
    row["desktop"] = desktop(row, where), arm
    if not row["world_hash"].strip() or row["codec"] != "h264" or row["action"] not in ACTIONS:
        raise ValueError(f"{where} invalid world, codec or action")
    for field, bits in INTEGER_BITS.items():
        if not re.fullmatch(r"0|[1-9][0-9]{0,19}", row[field]):
            raise ValueError(f"{where} invalid {field}")
        row[field] = int(row[field])
        if row[field] >= 1 << bits:
            raise ValueError(f"{where} {field} out of range")
    if row["session_bad"] or not row["frames_shown"]:
        raise ValueError(f"{where} decode errors or no displayed frames")
    for field in HIGHER + LOWER:
        if field in INTEGER_BITS:
            continue
        if field == "sharp_ms" and row["action"] != "idle":
            if row[field] != "NA":
                raise ValueError(f"{where} sharp_ms only applies to idle")
            continue
        if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", row[field]):
            raise ValueError(f"{where} missing or invalid {field}")
        row[field] = Decimal(row[field])


def validate(row, where):
    if not (0 < row["phase"] <= row["phase_count"] and row["width"] and row["height"]):
        raise ValueError(f"{where} invalid dimensions or phase")
    fps, duration = row["requested_source_fps"], row["duration_us"]
    if not fps or not duration or duration != row["source_frames"] * (1_000_000 // fps):
        raise ValueError(f"{where} invalid phase clock")
    # Reproduce the exporter's f64 calculations, then compare the full CSV decimals.
    if float(row["displayed_fps"]) != row["frames_shown"] * 1e6 / duration:
        raise ValueError(f"{where} inconsistent displayed_fps")
    if float(row["sent_datagram_bps"]) != row["sent_datagram_bytes"] * 8.0 * 1e6 / duration:
        raise ValueError(f"{where} inconsistent sent_datagram_bps")
    if (row["shown_psnr_p10"] > row["shown_psnr_p50"] or
            row["capture_to_display_p50_ms"] > row["capture_to_display_p95_ms"]):
        raise ValueError(f"{where} inverted percentiles")


def load(path):
    data, sessions = {}, {}
    for row, where in rows(path, FIELDS):
        where += f" {row['name']!r} seed={row['seed']} phase={row['phase']}"
        parse(row, where)
        validate(row, where)
        world = row["world_hash"], row["seed"]
        key = (*world, row["phase"])
        if key in data:
            raise ValueError(f"{where} duplicate {key}")
        data[key] = row
        first = sessions.setdefault(world, row)
        if any(first[k] != row[k] for k in WORLD + SESSION + ["desktop"]):
            raise ValueError(f"{where} inconsistent session {world}")
    # Every phase is unique and already in 1..phase_count.
    if not data or len(data) != sum(r["phase_count"] for r in sessions.values()):
        raise ValueError(f"{path} empty run or missing phases")
    return data


def check_manifest(path, data):
    expected = {}
    for item, where in rows(path, {"name"}):
        if item["name"] in expected:
            raise ValueError(f"{where} duplicate manifest name")
        expected[item["name"]] = item
    starts = [r for r in data.values() if r["phase"] == 1]
    if len(starts) != len(expected) or {r["name"] for r in starts} != expected.keys():
        raise ValueError(f"{path} world coverage mismatch")
    totals = dict.fromkeys(expected, 0)
    for row in data.values():
        totals[row["name"]] += row["source_frames"]
    for row in starts:
        name = row["name"]
        check_world(f"{path} {name}", expected[name], row, totals[name])


def check_world(where, item, row, frames):
    if any(item.get(key) != row.get(key) for key in SETTINGS):
        raise ValueError(f"{where} mismatched desktop settings")
    keys = ("seed", "width", "height", "world_hash", "sender_fps", "first_flight", "codec",
            "phase_count", "requested_source_fps", "phases", "source_fps")
    aliases = {"phases": "phase_count", "source_fps": "requested_source_fps"}
    for field in keys:
        key = aliases.get(field, field)
        if field in item and (key not in row or item[field] != str(row[key])):
            raise ValueError(f"{where} mismatched {field}")
    # The generator uses nominal whole seconds. Integer source ticks shorten duration_us.
    seconds, partial = divmod(frames, row["requested_source_fps"])
    if "seconds" in item and (partial or item["seconds"] != str(seconds)):
        raise ValueError(f"{where} mismatched seconds")


def regressions(before, after):
    if before.keys() != after.keys():
        raise ValueError(f"unpaired world, seed or phase {min(before.keys() ^ after.keys())}")
    for key, old in before.items():
        new = after[key]
        for field in WORKLOAD + ["desktop"]:
            if old[field] != new[field]:
                raise ValueError(f"{key} mismatched {field}")
        # Equal durations make the byte ceiling exact even if two f64 rates coincide.
        if (new["sent_datagram_bps"] <= old["sent_datagram_bps"] and
                new["sent_datagram_bytes"] > old["sent_datagram_bytes"]):
            yield key, "sent_datagram_bytes increased despite reported bps"
        for field in HIGHER + LOWER:
            if field in SESSION and old["phase"] != 1:
                continue
            if (new[field] < old[field] if field in HIGHER else new[field] > old[field]):
                yield key, f"{field} {old[field]} -> {new[field]}"


def startup_failures(after):
    for key, row in after.items():
        if row["phase"] != 1:
            continue
        if row["action"] != "idle":
            yield key, "startup requires an idle first phase"
            continue
        if row["first_picture_ms"] > 1000 or row["first_shown_psnr"] < 38:
            yield key, (f"first_picture_ms={row['first_picture_ms']} needs <=1000, "
                        f"first_shown_psnr={row['first_shown_psnr']} needs >=38")
        if row["first_picture_ms"] != row["sharp_ms"] or row["blurry_ms"] >= 500:
            yield key, (f"sharp_ms={row['sharp_ms']} must equal first_picture_ms="
                        f"{row['first_picture_ms']}, blurry_ms={row['blurry_ms']} needs <500")


def report(label, failures):
    for (world, seed, phase), detail in failures:
        print(f"{label} {world} seed={seed} phase={phase} {detail}")
    print(label, "FAIL" if failures else "PASS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--manifest", help="Require the exact world list by unique name")
    parser.add_argument("--startup", action="store_true",
                        help="Also require a clear first picture within 1 s on each idle start")
    args = parser.parse_args()
    try:
        before, after = load(args.baseline), load(args.candidate)
        if args.manifest:
            check_manifest(args.manifest, before)
        failures = list(regressions(before, after))
    except (OSError, csv.Error, ValueError) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2
    report("relative", failures)
    if args.startup:
        startup = list(startup_failures(after))
        report("startup", startup)
        failures.extend(startup)
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
