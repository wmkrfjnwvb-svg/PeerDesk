"""Audit per-action budgets from operations.csv. No network clocks are subtracted.

Only directly attributable single-action frames enter sensitivity estimates.
The first-packet remainder includes input delivery, dispatch and transit. It
is not an RTT measurement. Counterfactual rows keep this remainder fixed.
"""
import argparse
from collections import Counter
import csv
import math
from pathlib import Path


def q(seq, p):
    s = sorted(seq)
    return s[math.ceil(len(s) * p / 100) - 1]


def split(row):
    def ms(key):
        x = float(row[key + "_ms"])
        if not math.isfinite(x) or x < 0:
            raise ValueError(key)
        return x

    first = ms("first_packet")
    capture, wait, encode = map(ms, ("inject", "wait_encode", "encode"))
    remainder = first - capture - wait - encode
    if remainder < 0:
        raise ValueError("inconsistent host stamps")
    receive = ms("receive")
    assembly, queue, decode = map(ms, ("assembly", "queue", "decode"))
    gui = ms("gui")
    other = ms("total") - first - assembly - queue - decode - gui
    if other < -0.005 or abs(first + receive + gui - ms("total")) > 0.005:
        raise ValueError("inconsistent receive stamps")
    return dict(capture=capture, admission=wait, encode=encode, remainder=remainder,
                assembly=assembly, queue=queue, decode=decode, handoff=gui + other)


def audit(rows, seed):
    rows = [r for r in rows if r["seed"] == seed]
    if not rows:
        raise ValueError("no samples")
    counts = Counter(r["frame"] for r in rows)
    actions = []
    excluded = Counter()
    for r in rows:
        if counts[r["frame"]] != 1:
            excluded["shared"] += 1
            continue
        try:
            actions.append(split(r))
        except (KeyError, ValueError) as e:
            excluded[str(e)] += 1
    if not actions:
        raise ValueError("no attributable actions")
    print(seed, "all", len(rows), "paired", len(actions), "excluded", dict(excluded))
    print("all_ms", [q([float(r["total_ms"]) for r in rows], p) for p in (50, 95)])
    print("scenario,p50_ms,p95_ms")
    for label, keys, fraction in [
        ("baseline", (), 0), ("half_target", tuple(actions[0]), .5),
        ("half_host", ("capture", "admission", "encode"), .5),
        ("half_rx", ("assembly", "queue", "decode", "handoff"), .5),
        ("half_non_remainder", tuple(k for k in actions[0] if k != "remainder"), .5),
        ("remainder_only", tuple(k for k in actions[0] if k != "remainder"), 1),
    ]:
        totals = [sum(x.values()) - fraction * sum(x[k] for k in keys) for x in actions]
        print(f"{label},{q(totals, 50):.3f},{q(totals, 95):.3f}")
    tail = q([sum(x.values()) for x in actions], 95)
    print("tail dominant component", dict(Counter(max(x, key=x.get) for x in actions
                                                   if sum(x.values()) >= tail)))


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("csv", type=Path)
    ap.add_argument("seed")
    args = ap.parse_args()
    with args.csv.open(encoding="utf-8-sig") as f:
        audit(list(csv.DictReader(f)), args.seed)
