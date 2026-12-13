#!/usr/bin/env python3
"""Pair two complete MMSys startup experiments, including worlds with no picture.

CSV to stdout, counts to stderr. Exit 0 only when every candidate passes the
one-second startup gate and no metric regresses. Missing displays or decode
errors on either side fail (1). Invalid or unpaired evidence exits 2 without CSV.
"""
import argparse
import csv
from decimal import Decimal
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace

B = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("mmsys_startup_budget.py"))))
D = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("compare_desktop_metrics.py"))))
COST = "sent_datagram_bytes"
METRICS = [*B.PICTURE, COST, "sent_datagram_bps"]
REQUIRED = " ".join(sorted(D.FIELDS | {"first_flight"}))


def checked(row, arm, world_hash):
    """Keep valid missing-frame rows, which the general desktop gate rejects at parse time."""
    passed, missing = B.measurement(row, arm, world_hash, 3000)
    name = row["name"]
    typed = dict(row, desktop=None)
    for key, bits in D.INTEGER_BITS.items():
        typed[key] = B.GEN.number(row[key], f"{name} {key}", 0, 2**bits - 1)
    for key in D.HIGHER + D.LOWER:
        if key in D.INTEGER_BITS:
            continue
        if missing and key not in ("displayed_fps", "sent_datagram_bps"):
            if row[key] != "NA":
                raise ValueError(f"{name}: no picture but populated {key}")
            continue
        if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", row[key]):
            raise ValueError(f"{name}: invalid {key}")
        typed[key] = Decimal(row[key])
    D.validate(typed, name)
    if not missing and not typed[COST]:
        raise ValueError(f"{name}: picture without transmitted datagrams")
    typed["missing"] = int(missing)
    typed["pass_3s"] = int(passed)
    for deadline in (1, 3):
        late = missing or typed["first_picture_ms"] > deadline * 1000
        typed[f"timeout_{deadline}s"] = int(late)
    typed["pass_1s"] = int(passed and not typed["timeout_1s"])
    return typed


def compare(case, old, new):
    pair = dict(case=case["case"], world_hash=old["world_hash"], name=old["name"],
                seed=old["seed"], kind=case["kind"], band=case["band"])
    for label, row in (("before", old), ("after", new)):
        for key in ("first_flight", "frames_shown", "session_bad", "missing", "pass_1s", "pass_3s",
                    "timeout_1s", "timeout_3s", *METRICS):
            pair[f"{label}_{key}"] = row[key]
    for deadline in ("1s", "3s"):
        key = f"pass_{deadline}"
        pair[f"lost_{deadline}"] = int(old[key] and not new[key])
        late = f"timeout_{deadline}"
        pair[f"new_{late}"] = int(not old[late] and new[late])
    for key in METRICS:
        a, b = old[key], new[key]
        comparable = "NA" not in (a, b)
        pair[f"delta_{key}"] = b - a if comparable else "NA"
        pair[f"worse_{key}"] = int(b < a if key in D.HIGHER else b > a) if comparable else "NA"

    # Preserve the general desktop gate on all paired displays. Traffic is measurable
    # even when the decoder never produces a picture.
    key = (old["world_hash"], old["seed"], old["phase"])
    if old["missing"] or new["missing"]:
        worse = [k for k in (COST, "sent_datagram_bps") if new[k] > old[k]]
    else:
        worse = [detail for _, detail in D.regressions({key: old}, {key: new})]
    pair["regressions"] = " | ".join(worse)
    pair["failed"] = int(bool(worse or old["missing"] or old["session_bad"] or not new["pass_1s"]))
    return pair


def analyze(args):
    before = B.indexed(args.baseline, "name", REQUIRED)
    after = B.indexed(args.candidate, "name", REQUIRED)
    for name, world_hash, case, _ in B.worlds(args.manifest):
        if name not in before or name not in after:
            raise ValueError(f"missing paired world {name}")
        a, b = before.pop(name), after.pop(name)
        if a.keys() != b.keys():
            raise ValueError(f"{name}: columns differ across experiments")
        old = checked(a, args.before_arm, world_hash)
        new = checked(b, args.after_arm, world_hash)
        pair = compare(case, old, new)
        # List all exported changes, even improvements and changes outside the startup columns.
        pair["changed_fields"] = " ".join(k for k in a if k != "first_flight" and a[k] != b[k])
        yield pair
    if before or after:
        raise ValueError("extra worlds in startup experiment")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--manifest", required=True, type=Path)
    parser.add_argument("--before-arm", required=True, choices=B.IDR_BYTES)
    parser.add_argument("--after-arm", required=True, choices=B.IDR_BYTES)
    args = parser.parse_args()
    try:
        rows = list(analyze(args))
    except (OSError, ValueError, csv.Error) as exc:
        print(f"invalid evidence: {exc}", file=sys.stderr)
        return 2
    writer = csv.DictWriter(sys.stdout, rows[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    counts = ("before_pass_1s", "after_pass_1s", "lost_1s", "before_pass_3s", "after_pass_3s",
              "lost_3s", "new_timeout_1s", "new_timeout_3s", "before_missing", "after_missing", "failed")
    print(f"n={len(rows)}", *(f"{k}={sum(r[k] for r in rows)}" for k in counts),
          f"regressed_worlds={sum(bool(r['regressions']) for r in rows)}", file=sys.stderr)
    return int(any(r["failed"] for r in rows))


if __name__ == "__main__":
    sys.exit(main())
