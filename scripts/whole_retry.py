"""逐帧核对整帧缺失请求与实交补片。仅用于离线诊断。"""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
import sys

from service_replay import read


def inspect_frame(packets, arrivals):
    original = set()
    first = {}
    delivered = {}
    initial = 0
    for packet in packets:
        seq, part = int(packet["seq"]), int(packet["fragment"])
        if packet["kind"] != "rtx":
            if packet["kind"] == "original":
                original.add(part)
            initial += int(seq in arrivals)
            continue
        first.setdefault(part, (seq, int(packet["wire_bytes"])))
        if seq in arrivals:
            delivered[part] = min(delivered.get(part, arrivals[seq]), arrivals[seq])
    missing = {i: size for i, (seq, size) in first.items() if seq not in arrivals}
    times = list(delivered.values())
    complete = bool(original) and original == delivered.keys() and not initial
    return dict(
        originals=len(original), initial_arrived=initial,
        not_retried=len(original - first.keys()),
        first_retry_missing=len(missing),
        first_retry_missing_bytes=sum(missing.values()),
        last_missing_fragment=max(missing, default=None),
        last_arrival_us=max(times) if complete else None,
        arrival_span_us=max(times) - min(times) if complete else None,
    )


def audit(root):
    requests = defaultdict(list)
    for row in read(root, "feedback"):
        for token in row["nacks"].split("|"):
            if token.endswith(":65535"):
                requests[int(token.split(":")[0])].append(row)
    packets = defaultdict(list)
    for row in read(root, "pacing"):
        if row["kind"] != "probe":
            packets[int(row["frame"])].append(row)
    arrivals = {int(r["seq"]): int(r["arrived_us"]) for r in read(root, "arrivals")}
    for frame, reports in requests.items():
        if frame not in packets:
            raise ValueError(f"{root} 帧 {frame} 无出队信息")
        received = [int(r["processed_us"]) for r in reports if r["processed_us"] != "NA"]
        yield dict(world=root.name, frame=frame, requests=len(reports),
                   generated_us=min(int(r["generated_us"]) for r in reports),
                   processed_us=min(received, default=None),
                   **inspect_frame(packets[frame], arrivals))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", type=Path, nargs="+")
    rows = [row for root in parser.parse_args().traces for row in audit(root)]
    if rows:
        writer = csv.DictWriter(sys.stdout, fieldnames=rows[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
