#!/usr/bin/env python3
"""Compare desktop_metrics CSVs with zero tolerance per world, seed and phase.

Displayed FPS and PSNR must hold or rise. Delays, blur, freezes and traffic
must hold or fall independently. Sent datagram bps includes headers, repairs
and probes. It measures total traffic cost, not link capacity, useful payload
goodput or waste in isolation. No improvement offsets any regression.
First-flight experiments must use the same arm. For an explicit comparison
between startup arms, use mmsys_startup_compare.py.
Optionally pair the two receiver report files to check decoder completions,
unfinished work, queue time and reverse traffic once per world.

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


def unsigned(value, field, bits, where):
    if not re.fullmatch(r"0|[1-9][0-9]{0,19}", value):
        raise ValueError(f"{where} invalid {field}")
    n = int(value)
    if n >= 1 << bits:
        raise ValueError(f"{where} {field} out of range")
    return n


def parse(row, where):
    # The experiment override is chosen after loading the world, outside its hash.
    arm = row.get("first_flight")
    if arm is not None and not arm.strip():
        raise ValueError(f"{where} missing first_flight")
    row["desktop"] = desktop(row, where), arm
    if not row["world_hash"].strip() or row["codec"] != "h264" or row["action"] not in ACTIONS:
        raise ValueError(f"{where} invalid world, codec or action")
    for field, bits in INTEGER_BITS.items():
        row[field] = unsigned(row[field], field, bits, where)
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


def load(path, supplied=None):
    data, sessions = {}, {}
    if supplied is None:
        supplied = rows(path, FIELDS)
    for row, where in supplied:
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


# desktop_metrics --receiver-reports writes one row per world, never per phase.
PEER_HEADER = ("world_hash offered completed unfinished queue_max_us reverse_bytes "
               "extra_bytes reports accepted ignored rejected").split()
PEER_LOWER = ("unfinished", "queue_max_us", "reverse_bytes", "extra_bytes")


def paired_metrics(baseline, candidate):
    # Retain the original no-display rejection, but name all affected worlds at once.
    runs = [list(rows(path, FIELDS)) for path in (baseline, candidate)]
    affected = set()
    for label, run in zip(("baseline", "candidate"), runs):
        empty = [row["world_hash"] for row, _ in run if row["frames_shown"] == "0"]
        if empty:
            worlds = set(empty)
            affected.update(worlds)
            print(f"{label} zero_display_worlds={len(worlds)} zero_display_phases={len(empty)} "
                  f"hashes={','.join(sorted(worlds))}", file=sys.stderr)
    if affected:
        raise ValueError(f"no displayed frames in one or more phases, affected_worlds={len(affected)}")
    return load(baseline, runs[0]), load(candidate, runs[1])


def load_peers(path, metrics):
    sessions = {}
    for (world, seed, _), row in metrics.items():
        if "first_flight" in row:
            raise ValueError("receiver reports cannot accompany first-flight experiments")
        identity, source, shown, duration = sessions.get(world, (seed, 0, 0, 0))
        if seed != identity:
            raise ValueError(f"{world} cannot pair one receiver row with multiple seeds")
        sessions[world] = (seed, source + row["source_frames"], shown + row["frames_shown"],
                           duration + row["duration_us"])

    data = {}
    with open(path, encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, strict=True)
        if next(reader, None) != PEER_HEADER:
            raise ValueError(f"{path} expected exact receiver report header")
        for values in reader:
            where = f"{path} line {reader.line_num}"
            if len(values) != len(PEER_HEADER):
                raise ValueError(f"{where} malformed receiver row")
            world = values[0]
            if not re.fullmatch("[0-9a-f]{16}", world) or world not in sessions or world in data:
                raise ValueError(f"{where} invalid, unexpected or duplicate receiver world {world!r}")
            where += f" {world}"
            r = {field: unsigned(value, field, 64, where)
                 for field, value in zip(PEER_HEADER[1:], values[1:])}
            _, source, shown, duration = sessions[world]
            if (r["offered"] != r["completed"] + r["unfinished"] or
                    not shown <= r["completed"] <= r["offered"] <= source or
                    r["queue_max_us"] > duration):
                raise ValueError(f"{where} inconsistent decoder counts or queue time")
            # The final reports may still be in flight. Extra bytes are part of reverse bytes.
            if (r["rejected"] or not 0 < r["reports"] <= r["completed"] or
                    r["accepted"] + r["ignored"] > r["reports"] or
                    not r["reports"] <= r["extra_bytes"] <= r["reverse_bytes"]):
                raise ValueError(f"{where} rejected or inconsistent receiver feedback")
            data[world] = r
    if missing := sessions.keys() - data.keys():
        raise ValueError(f"{path} missing receiver worlds {sorted(missing)}")
    return data


def report_peers(before, after):
    failures = 0
    for world, old in before.items():
        new = after[world]
        for field in ("completed", *PEER_LOWER):
            if (new[field] < old[field] if field == "completed" else new[field] > old[field]):
                print(f"receiver {world} {field} {old[field]} -> {new[field]}")
                failures += 1
    for field in ("offered", "reports", "accepted", "ignored"):
        up = sum(after[k][field] > v[field] for k, v in before.items())
        down = sum(after[k][field] < v[field] for k, v in before.items())
        print(f"receiver diagnostic {field} up={up} down={down}")
    print("receiver", "FAIL" if failures else "PASS", f"worlds={len(before)} regressions={failures}")
    return failures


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


def diagnostic_rows(path):
    """Collect individually usable phase rows only after the strict gate has failed."""
    data, sessions = {}, {}
    for row, where in rows(path, FIELDS):
        phase = unsigned(row["phase"], "phase", 64, where)
        seed = unsigned(row["seed"], "seed", 64, where)
        world = row["world_hash"], seed
        key = *world, phase
        if key in data:
            raise ValueError(f"{where} duplicate {key}")
        identity = tuple(row.get(k) for k in WORLD + SESSION + [*SETTINGS, "sender_fps", "first_flight"])
        if sessions.setdefault(world, identity) != identity:
            raise ValueError(f"{where} inconsistent session {world}")
        try:
            parse(row, where)
            validate(row, where)
        except ValueError as issue:
            data[key] = str(issue)
        else:
            data[key] = row
    return data


def explain_incomplete(baseline, candidate):
    # A diagnostic never yields a pass or substitutes a measured value for a missing one.
    runs = [diagnostic_rows(path) for path in (baseline, candidate)]
    for key in sorted(runs[0].keys() | runs[1].keys()):
        world, seed, phase = key
        label = f"diagnostic {world} seed={seed} phase={phase}"
        old, new = [run.get(key, "missing phase") for run in runs]
        if isinstance(old, str) or isinstance(new, str):
            reasons = [msg for msg in (old, new) if isinstance(msg, str)]
            print(f"{label} not compared: {' / '.join(reasons)}", file=sys.stderr)
            continue
        for _, detail in regressions({key: old}, {key: new}):
            print(f"{label} {detail}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--manifest", help="Require the exact world list by unique name")
    parser.add_argument("--startup", action="store_true",
                        help="Also require a clear first picture within 1 s on each idle start")
    parser.add_argument("--receiver-reports", metavar=("BASELINE_CSV", "CANDIDATE_CSV"),
                        nargs=2, action="append", help="Also require paired per-world receiver evidence")
    parser.add_argument("--explain", action="store_true",
                        help="On invalid evidence, also diagnose readable phase pairs. Still exits 2.")
    args = parser.parse_args()
    peers = None
    try:
        if args.receiver_reports:
            if len(args.receiver_reports) != 1:
                raise ValueError("provide --receiver-reports once with both files")
            before, after = paired_metrics(args.baseline, args.candidate)
            old, new = args.receiver_reports[0]
            peers = load_peers(old, before), load_peers(new, after)
        else:
            before, after = load(args.baseline), load(args.candidate)
        if args.manifest:
            check_manifest(args.manifest, before)
        failures = list(regressions(before, after))
    except (OSError, csv.Error, ValueError) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        if args.explain:
            try:
                explain_incomplete(args.baseline, args.candidate)
            except (OSError, csv.Error, ValueError) as issue:
                print(f"diagnostic stopped: {issue}", file=sys.stderr)
        return 2
    report("relative", failures)
    if args.startup:
        startup = list(startup_failures(after))
        report("startup", startup)
        failures.extend(startup)
    peer_failures = report_peers(*peers) if peers else 0
    return int(bool(failures or peer_failures))


if __name__ == "__main__":
    sys.exit(main())
