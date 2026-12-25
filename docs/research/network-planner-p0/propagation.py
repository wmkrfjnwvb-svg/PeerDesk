"""Bound causal input to display using only propagation in the paired world.

This is a lower bound, never a correction to a measured delay. The simulated
desktop starts at the source and does not measure input over the reverse link.
"""
import argparse
import csv
from collections import Counter, defaultdict
from pathlib import Path
import re
import sys

from gate60 import load
from replay_suite import controls, sha


def bounds(world):
    """Return forward and reverse minima in us, or None for unsupported plans."""
    # Layout 1. Net::set_link applies the same link in each direction. Taking
    # a minimum over every step is safe even when the two packets see different
    # states. Include down steps too. This can only make the bound weaker.
    count = re.search(r"^links (\d+)$", world, re.M)
    if count:
        steps = re.findall(r"^link\.(\d+) (.+)$", world, re.M)
        if not steps or [int(i) for i, _ in steps] != list(range(int(count[1]))):
            return None
        fields = [dict(f.split("=", 1) for f in spec.split()) for _, spec in steps]
        if fields[0].get("at") != "0":
            return None
        delay = min(int(s["delay_us"]) for s in fields)
        return delay, delay
    # Layout 2. Only accept the five unchanging segments in each direction.
    if not all(re.search(rf"^seg_{key} 0$", world, re.M) for key in ["routes", "steps"]):
        return None
    pairs = []
    for direction in ["fwd", "rev"]:
        links = re.findall(rf"^seg\.([\w-]+)\.{direction} (.+)$", world, re.M)
        if sorted(k for k, _ in links) != ["a-egress", "a-lan", "b-egress", "b-lan", "public"]:
            return None
        delays = [re.search(r"(?:^| )delay=fixed:(\d+)(?: |$)", s) for _, s in links]
        if not all(delays):
            return None
        pairs.append(sum(int(d[1]) for d in delays))
    return tuple(pairs)


def band(pair):
    if pair is None:
        return "unclassified"
    rtt = sum(pair)
    if rtt < 35000:
        return "lt35"
    if rtt <= 45000:
        return "35_to_45"
    return "over45_to_60" if rtt <= 60000 else "gt60"


def summarize(index, tasks):
    counts = defaultdict(Counter)
    seen = set()
    for group, key, path in tasks:
        row = index[group, key]
        if (group, key) in seen or sha(path) != row["input"]:
            raise ValueError(f"{group}/{key} repeated or wrong source")
        seen.add((group, key))
        pair = bounds(path.read_text())
        if pair:
            for field in ["capture_p95_us", "p95_us"]:
                if row[field] and int(row[field]) < pair[0]:
                    raise ValueError(f"{group}/{key} {field} below forward propagation")
        flags = dict(n=1, fwd_gt60=int(pair is not None and pair[0] > 60000),
                     fwd_gt200=int(pair is not None and pair[0] > 200000),
                     no_picture=int(not row["shown_p10_db"]),
                     p10_lt43=int(bool(row["shown_p10_db"]) and float(row["shown_p10_db"]) < 43),
                     measured=int(bool(row["p95_us"])),
                     change_gt60=int(bool(row["p95_us"]) and int(row["p95_us"]) > 60000),
                     pending=int(row["pending"]), freezes=int(row["freezes"]),
                     freezes_fwd_gt200=int(row["freezes"]) if pair and pair[0] > 200000 else 0)
        for name in (["ALL", "A3"] if group == "population" else ["ALL"]):
            counts[name, band(pair)].update(flags)
    if seen != index.keys():
        raise ValueError("missing world")
    return counts


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["inputs", "history", "population", "paired"]:
        p.add_argument(name, type=Path)
    args = p.parse_args()
    tasks = list(controls(args.inputs, args.history))
    tasks.extend(("population", f.stem, f) for f in sorted(args.population.glob("*.world")))
    counts = summarize(load(args.paired), tasks)
    writer = csv.DictWriter(sys.stdout, ["group", "min_rtt_ms", *next(iter(counts.values()))],
                            lineterminator="\n")
    writer.writeheader()
    for group in ["ALL", "A3"]:
        for which in ["lt35", "35_to_45", "over45_to_60", "gt60", "unclassified"]:
            if (group, which) in counts:
                writer.writerow(dict(group=group, min_rtt_ms=which, **counts[group, which]))


if __name__ == "__main__":
    main()
