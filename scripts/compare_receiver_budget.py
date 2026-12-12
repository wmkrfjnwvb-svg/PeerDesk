#!/usr/bin/env python3
"""Compare the fixed receiver_budget experiment per (fps, service_us, delay_us).

Use exported precision exactly. Exit 0 on pass, 1 on any regression, 2 on
incomplete, invalid or incomparable evidence. The CSV does not identify the
build, codec or source bytes. Keep the run commands and revision with each CSV.
"""

import argparse
import csv
from decimal import Decimal
from itertools import product
import re
import sys


HEADER = ("fps,service_us,delay_us,source_frames,frames,completed,shown,unfinished,"
          "queue_p50_us,queue_p95_us,queue_max_us,latency_p95_ms,max_wait_ms,freezes,"
          "first_ms,psnr_p10,psnr_p50,end_psnr,sent_bytes,reverse_bytes,extra_bytes,"
          "reports,accepted,ignored,rejected,bad,retransmitted,wall_p95_us").split(",")
GRID = set(product((30, 60, 144, 240, 360), (2000, 4000, 20000), (2000, 90000)))
MS = ("latency_p95_ms", "max_wait_ms", "first_ms")
PSNR = ("psnr_p10", "psnr_p50", "end_psnr")
HIGHER = ("completed", "shown", *PSNR)
# extra_bytes is already inside reverse_bytes. Bound it separately, never add it again.
LOWER = ("unfinished", "queue_p50_us", "queue_p95_us", "queue_max_us",
         *MS, "freezes", "sent_bytes", "reverse_bytes", "extra_bytes", "retransmitted")
DIAGNOSTICS = ("frames", "reports", "accepted", "ignored", "wall_p95_us")
U32 = {"fps", "source_frames", "frames", "freezes", "bad", "retransmitted"}


def number(field, token, where):
    if field in MS or field in PSNR:
        digits = 3 if field in MS else 5
        if re.fullmatch(rf"(?:0|[1-9][0-9]{{0,3}})\.[0-9]{{{digits}}}", token):
            return Decimal(token)
    elif re.fullmatch(r"0|[1-9][0-9]{0,19}", token):
        value = int(token)
        if value < (1 << (32 if field in U32 else 64)):
            return value
    raise ValueError(f"{where}: invalid {field}")


def validate(r, where):
    key = (r["fps"], r["service_us"], r["delay_us"])
    if key not in GRID or r["source_frames"] != 2 * r["fps"]:
        raise ValueError(f"{where}: unexpected settings or source_frames")
    if r["bad"] or r["rejected"]:
        raise ValueError(f"{where}: bad and rejected must both be zero")
    # Sent frames can still be in flight. Only jobs at the worker count as unfinished.
    if not (0 < r["shown"] <= r["completed"] and r["freezes"] <= r["shown"] and
            r["completed"] + r["unfinished"] <= r["frames"] <= r["source_frames"]):
        raise ValueError(f"{where}: inconsistent frame counts")
    duration = (1_000_000 // r["fps"]) * r["source_frames"]
    if not 0 <= r["queue_p50_us"] <= r["queue_p95_us"] <= r["queue_max_us"] <= duration:
        raise ValueError(f"{where}: inconsistent queue times")
    if (any(r[k] * 1000 > duration for k in MS) or
            min(r["first_ms"], r["latency_p95_ms"]) * 1000 < r["service_us"] + r["delay_us"] or
            r["completed"] * r["service_us"] + r["delay_us"] > duration):
        raise ValueError(f"{where}: inconsistent service or session times")
    # luma_psnr returns 99 at MSE <= 1e-9, otherwise 10 log10(255² / MSE) < 139.
    if r["psnr_p10"] > r["psnr_p50"] or any(r[k] >= 139 for k in PSNR):
        raise ValueError(f"{where}: inconsistent PSNR")
    if not r["sent_bytes"] or not r["reports"] <= r["extra_bytes"] <= r["reverse_bytes"]:
        raise ValueError(f"{where}: inconsistent byte counts")
    # An accepted or ignored disposition requires delivery. Reports can be in flight at stop.
    if not (0 < r["reports"] <= r["completed"] and
            r["accepted"] + r["ignored"] <= r["reports"]):
        raise ValueError(f"{where}: inconsistent report counts")
    return key


def load(path):
    data = {}
    with open(path, encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, strict=True)
        if next(reader, None) != HEADER:
            raise ValueError(f"{path}: expected exact receiver_budget header")
        for tokens in reader:
            where = f"{path}:{reader.line_num}"
            if len(tokens) != len(HEADER):
                raise ValueError(f"{where}: wrong column count")
            row = {k: number(k, v, where) for k, v in zip(HEADER, tokens)}
            key = validate(row, where)
            if key in data:
                raise ValueError(f"{where}: duplicate {key}")
            data[key] = row
    if missing := GRID.difference(data):
        raise ValueError(f"{path}: missing {sorted(missing)}")
    return data


def compare(before, after):
    failed = set()
    regressions = 0
    print("Per-cell changes, largest signed delta by magnitude @fps/service_us/delay_us")
    print("extra_bytes is a subset of reverse_bytes. Both have independent upper bounds.")
    for field in HIGHER + LOWER + DIAGNOSTICS:
        up = down = 0
        largest, cell = 0, None
        for key in sorted(GRID):
            a, b = before[key][field], after[key][field]
            up += b > a
            down += b < a
            if abs(b - a) > abs(largest):
                largest, cell = b - a, key
            if (field in HIGHER and b < a) or (field in LOWER and b > a):
                fps, service, delay = key
                print(f"FAIL fps={fps} service_us={service} delay_us={delay} {field} {a} -> {b}")
                failed.add(key)
                regressions += 1
        rule = "higher" if field in HIGHER else "lower" if field in LOWER else "diagnostic"
        peak = f" largest={largest:+}@{'/'.join(map(str, cell))}" if cell else ""
        print(f"{rule} {field} up={up} down={down} same={len(GRID) - up - down}{peak}")
    print("frames counts sent frames. shown counts displays. bad and rejected must be zero.")
    print(f"{'FAIL' if failed else 'PASS'} cells={len(GRID)} failed_cells={len(failed)} "
          f"regressions={regressions}")
    return int(bool(failed))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    args = parser.parse_args(argv)
    try:
        return compare(load(args.before), load(args.after))
    except (OSError, ValueError, csv.Error) as exc:
        print(f"INVALID {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
