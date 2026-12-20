"""Rebuild anonymous issue routing from the published 1219 metrics directory."""
import csv
import gzip
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path


def rows(root, filename):
    reader = gzip.open if filename.endswith(".gz") else open
    with reader(root / filename, "rt", encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def build(root):
    copies = defaultdict(list)
    series = {}
    kinds = {}
    for row in rows(root, "sources.csv"):
        key, pack = row["seed"], row["archive"]
        if not re.fullmatch("[LPT][0-9]{4}", key) or not re.fullmatch("A[0-9]{2}", pack):
            raise ValueError("unexpected source identifier")
        if (key not in copies) != (row["first"] == "1"):
            raise ValueError("noncanonical first occurrence")
        copies[key].append(pack)
        if row["first"] == "1":
            kinds[key] = row["kind"]
            for label in ("series", "isolated"):
                for s in row[label].split():
                    if s in series:
                        raise ValueError("ambiguous series")
                    series[s] = key
    if Counter(kinds.values()) != {"log": 581, "pdsr": 585, "part": 1}:
        raise ValueError("unexpected 1219 coverage")
    tags = defaultdict(set)
    counts = Counter()
    seen = set()
    for row in rows(root, "sessions.csv"):
        key = row["seed"]
        if row["complete"] != "1" or kinds[key] != "pdsr" or key in seen:
            raise ValueError("invalid recording")
        seen.add(key)
        counts[key] = int(row["frames"]) + int(row["views"])
        for field, threshold, tag in [
            ("rtt95_ms", 80, "rtt"), ("network_queue95_ms", 40, "rate"),
            ("encode95_ms", 33, "encode"), ("decode95_ms", 33, "decode"),
            ("decode95_ms", 25, "decode-mid"), ("receive95_ms", 80, "batch"),
            ("quic_losses", 1, "loss"), ("congestion_events", 1, "rate"),
        ]:
            if row[field] and float(row[field]) >= threshold:
                tags[key].add(tag)
    if len(seen) != 585:
        raise ValueError("missing sessions")
    for row in rows(root, "remote.csv"):
        key = row["seed"]
        if key not in seen:
            raise ValueError("orphan feedback")
        if int(row["queue_us"]) >= 40000 or int(row["service_us"]) >= 33000:
            tags[key].add("decode")
        if int(row["assembly_us"]) >= 80000:
            tags[key].add("batch")
    consumed = set()
    for name in ("series.csv.gz", "mixed.csv.gz"):
        for row in rows(root, name):
            consumed.add(row["series"])
            key = series[row["series"]]
            counts[key] += 1
            for field, threshold, tag in [("rtt_ms", 80, "rtt"), ("encode_ms", 33, "encode"),
                                          ("gap_ms", 250, "wake")]:
                if row[field] and float(row[field]) >= threshold:
                    tags[key].add(tag)
    if consumed != set(series):
        raise ValueError("missing text series")
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["source", "first", "all_packs", "copies", "samples", "cases"])
    for key, packs in sorted(copies.items()):
        if counts[key]:
            tags[key].add("work")
        out.writerow([key, packs[0], " ".join(sorted(set(packs))), len(packs),
                      counts[key], " ".join(sorted(tags[key]))])


if __name__ == "__main__":
    build(Path(sys.argv[1]))
