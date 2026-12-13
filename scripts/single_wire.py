"""按软件 H.264 编码用途汇总实发成本及单片校验的到达先后。"""
import argparse
from collections import Counter, defaultdict
import csv
import gzip
from pathlib import Path
import sys

from refine_evidence import events
from service_replay import read


def classify(original, parity):
    if original is None:
        return "neither" if parity is None else "parity_only"
    if parity is None:
        return "original_only"
    if original == parity:
        return "tie"
    return "original_first" if original < parity else "parity_first"


def measure(packets, arrivals, originals, checks):
    cost = Counter()
    times = defaultdict(list)
    for packet in packets:
        kind = packet["kind"]
        cost[kind] += int(packet["wire_bytes"])
        times[kind].append(arrivals.get(int(packet["seq"])))
    if originals != 1 or checks > 1:
        single = "multi"
    elif len(times["original"]) != 1 or len(times["parity"]) != checks:
        single = "unfinished"
    elif checks == 0:
        single = "unprotected"
    else:
        single = classify(times["original"][0], times["parity"][0])
    return dict(wire=sum(cost.values()), original=cost["original"],
                parity=cost["parity"], retry=cost["rtx"], single=single)


def encoded(root):
    path = root / "encode.log"
    stream = path.open() if path.exists() else gzip.open(root / "encode.log.gz", "rt")
    with stream:
        return events(stream)


def audit(root):
    kinds = {p["frame_id"]: p["kind"] for p in encoded(root) if p["outcome"] == "encoded"}
    arrivals = {int(r["seq"]): int(r["arrived_us"]) for r in read(root, "arrivals")}
    grouped = defaultdict(list)
    for packet in read(root, "pacing"):
        if packet["kind"] != "probe":
            grouped[packet["frame"]].append(packet)
    for row in read(root, "debug"):
        if row["event"] != "publish":
            continue
        frame = row["frame_id"]
        spec = dict(kv.split("=", 1) for kv in row["detail"].split())
        ledger = measure(grouped.pop(frame, []), arrivals,
                         int(spec["original"]), int(spec["parity"]))
        yield dict(world=root.name, frame=frame, kind=kinds[frame], **ledger)
    if grouped:
        raise ValueError(f"{root} 有未匹配发布事件的帧")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", type=Path, nargs="+")
    writer = None
    for root in parser.parse_args().traces:
        for row in audit(root):
            if writer is None:
                writer = csv.DictWriter(sys.stdout, fieldnames=row.keys(), lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
