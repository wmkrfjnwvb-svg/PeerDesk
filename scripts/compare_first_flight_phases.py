#!/usr/bin/env python3
"""Diagnose two explicitly labelled desktop_metrics startup arms on frozen ms144 phases.

CSV to stdout, independent metric counts to stderr. Exit 3 for diagnostics
(including incomplete cells), 2 for invalid or unpaired evidence. Never passes.
"""
import argparse
import csv
from decimal import Decimal, localcontext
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace

D = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("compare_desktop_metrics.py"))))
V = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("compare_first_visible.py"))))
SESSION = [*D.SESSION, "session_bad"]
METRICS = [*D.HIGHER, *D.LOWER, "frames_shown", "sent_datagram_bytes", "session_bad"]
DISPLAY = "shown_psnr_p10 shown_psnr_p50 end_psnr capture_to_display_p50_ms capture_to_display_p95_ms".split()
FIELDS = D.FIELDS | {"first_flight"}


def check_arms(before, after):
    if before == after or before.startswith("fluid-") != after.startswith("fluid-"):
        raise ValueError("require distinct arms on the same serialization model")
    for arm in (before, after):
        if arm.removeprefix("fluid-") in ("calibrated-wide", "calibrated-rows"):
            continue
        if not V.arm_fields(arm, False):
            raise ValueError("explicit first_flight required")


def phases(world):
    fps = int(world["fps"])
    for n in range(1, int(world["phases"]) + 1):
        action, frames = world[f"phase.{n - 1}"].split()
        count = int(frames.removeprefix("frames="))
        yield dict({k: world[k] for k in V.IDENTITY}, phase=str(n), phase_count=world["phases"],
                   action=action.removeprefix("action="), requested_source_fps=str(fps),
                   source_frames=str(count), duration_us=str(count * (1_000_000 // fps)))


def number(field, value, where):
    if field in D.INTEGER_BITS:
        if re.fullmatch(r"0|[1-9][0-9]{0,19}", value) and int(value) < 1 << D.INTEGER_BITS[field]:
            return int(value)
    elif value == "NA":
        return None
    elif re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", value):
        n = Decimal(value)
        if "psnr" not in field or 0 < n <= 99:
            return n
    raise ValueError(f"{where} invalid {field}")


def check_phase(row, sample, where):
    duration = int(row["duration_us"])
    shown = sample["frames_shown"]
    # An empty display interval can still incur traffic, waiting, blur and freezes.
    if not shown and (any(sample[k] is not None for k in DISPLAY) or sample["max_wait_ms"] == 0):
        raise ValueError(f"{where} fabricated display measurements")
    if (not shown or row["action"] != "idle") and sample["sharp_ms"] is not None:
        raise ValueError(f"{where} unexpected sharp_ms")
    for field in ("sharp_ms", "blurry_ms"):
        if sample[field] is not None and sample[field] > Decimal(duration) / 1000:
            raise ValueError(f"{where} {field} exceeds phase")
    for low, high in (("shown_psnr_p10", "shown_psnr_p50"),
                      ("capture_to_display_p50_ms", "capture_to_display_p95_ms")):
        if sample[low] is not None and sample[high] is not None and sample[low] > sample[high]:
            raise ValueError(f"{where} inverted {low} and {high}")
    for field, count in (("displayed_fps", shown), ("sent_datagram_bps", sample["sent_datagram_bytes"] * 8)):
        if sample[field] is not None and float(sample[field]) != count * 1e6 / duration:
            raise ValueError(f"{where} inconsistent {field}")


def check_session(rows, where):
    first = rows[0]
    if any(r[k] != first[k] for r in rows for k in SESSION):
        raise ValueError(f"{where} inconsistent session metrics")
    elapsed = shown = frames = 0
    picture = first["first_picture_ms"]
    for row in rows:
        end = elapsed + Decimal(row["duration_us"]) / 1000
        if row["frames_shown"] and not shown and picture is not None:
            if not (0 < picture <= end and picture >= elapsed):
                raise ValueError(f"{where} first_picture_ms outside first displayed phase")
            if row["sharp_ms"] is not None and elapsed + row["sharp_ms"] < picture:
                raise ValueError(f"{where} sharp before first picture")
        shown += row["frames_shown"]
        frames += int(row["source_frames"])
        if shown > frames:
            raise ValueError(f"{where} displayed more frames than captured")
        # Waits and capture latencies can span earlier phases.
        for k in ("max_wait_ms", "capture_to_display_p50_ms", "capture_to_display_p95_ms"):
            if row[k] is not None and row[k] > end:
                raise ValueError(f"{where} phase {row['phase']} impossible {k}")
        elapsed = end
    if not shown and any(first[k] is not None for k in D.SESSION):
        raise ValueError(f"{where} first picture without any display")


def load(path, expected, arm):
    data = {}
    for row, where in D.rows(path, FIELDS):
        key = row["world_hash"], row["phase"]
        if row.keys() != FIELDS or row["first_flight"] != arm:
            raise ValueError(f"{where} unexpected columns or first_flight")
        if key not in expected or key in data:
            raise ValueError(f"{where} unexpected or duplicate phase {key}")
        for field, value in expected[key].items():
            if row[field] != value:
                raise ValueError(f"{where} {key} mismatched {field}")
        sample = {k: number(k, row[k], where) for k in METRICS}
        check_phase(row, sample, where)
        data[key] = dict(row, **sample)
    if missing := expected.keys() - data.keys():
        raise ValueError(f"{path} missing {len(missing)} phases including {min(missing)}")
    sessions = {}
    for key in expected:
        sessions.setdefault(key[0], []).append(data[key])
    for world, rows in sessions.items():
        check_session(rows, f"{path} {world}")
    return data


def compare(phase, old, new):
    pair = dict(scope="flight-diagnostic", **phase)
    worse, better, lost, gained = [], [], [], []
    metrics = [k for k in METRICS if (k not in SESSION or phase["phase"] == "1")
               and (k != "sharp_ms" or phase["action"] == "idle")]
    for side, row in (("before", old), ("after", new)):
        pair[f"{side}_first_flight"] = row["first_flight"]
        pair[f"{side}_zero_display"] = int(not row["frames_shown"])
        pair[f"{side}_missing"] = " ".join(k for k in metrics if row[k] is None)
    for k in metrics:
        a, b = old[k], new[k]
        pair[f"before_{k}"] = "NA" if a is None else a
        pair[f"after_{k}"] = "NA" if b is None else b
        if a is None or b is None:
            pair[f"delta_{k}"] = "NA"
            if a != b:
                (lost if b is None else gained).append(k)
        else:
            pair[f"delta_{k}"] = b - a
            if a != b:
                higher = k in D.HIGHER or k == "frames_shown"
                (worse if (b < a) == higher else better).append(k)
    return dict(pair, worse=" ".join(worse), better=" ".join(better),
                lost=" ".join(lost), gained=" ".join(gained))


def report(pairs):
    def worlds(rows):
        return len({p["world_hash"] for p in rows})

    regressed = [p for p in pairs if p["worse"]]
    incomplete = [p for p in pairs if p["before_missing"] or p["after_missing"]]
    print(f"flight-diagnostic worlds={worlds(pairs)} phases={len(pairs)}",
          f"before={pairs[0]['before_first_flight']} after={pairs[0]['after_first_flight']}",
          f"regressed_worlds={worlds(regressed)} regressed_phases={len(regressed)}",
          f"incomplete_worlds={worlds(incomplete)} incomplete_phases={len(incomplete)}",
          *(f"{s}_zero_display={sum(p[s + '_zero_display'] for p in pairs)}" for s in ("before", "after")),
          file=sys.stderr)
    for k in METRICS:
        applicable = [p for p in pairs if f"delta_{k}" in p]
        paired = sum(p[f"delta_{k}"] != "NA" for p in applicable)
        worse = [p for p in applicable if k in p["worse"].split()]
        print(k, f"paired={paired} worse={len(worse)} worse_worlds={worlds(worse)}",
              f"missing={len(applicable) - paired}",
              *(f"{name}={sum(k in p[name].split() for p in applicable)}" for name in ("better", "lost", "gained")),
              file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--worlds", required=True, type=Path)
    parser.add_argument("--before-arm", required=True)
    parser.add_argument("--after-arm", required=True)
    args = parser.parse_args()
    try:
        check_arms(args.before_arm, args.after_arm)
        expected = {(key, p["phase"]): p for key, w in V.world_set(args.worlds).items() for p in phases(w)}
        old = load(args.baseline, expected, args.before_arm)
        new = load(args.candidate, expected, args.after_arm)
    except (OSError, ValueError, csv.Error) as exc:
        print(f"invalid evidence: {exc}", file=sys.stderr)
        return 2
    with localcontext() as ctx:
        ctx.prec = 64
        pairs = [compare(p, old[k], new[k]) for k, p in expected.items()]
    # Phase 1 of the pinned ms144 workload is idle and contains all session fields.
    writer = csv.DictWriter(sys.stdout, pairs[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(pairs)
    report(pairs)
    return 3


if __name__ == "__main__":
    sys.exit(main())
