"""按已处理的逐包反馈重建已发原片的接收跨度，不推断估计器是否采用。"""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
import sys

from pair_receipts import receipts
from service_replay import read


def measured(pacing, feedback):
    by_seq = receipts(feedback)
    originals = defaultdict(list)
    for packet in pacing:
        if packet["kind"] == "original":
            originals[packet["frame"]].append(packet)
    for frame, packets in originals.items():
        if any(p["seq"] not in by_seq for p in packets):
            continue
        reports = [by_seq[p["seq"]] for p in packets]
        arrived = [at for at, _, _ in reports if at is not None]
        if len(arrived) < 2:
            continue
        sent = [int(p["at_us"]) for p in packets]
        delta = max(arrived) - min(arrived) - (max(sent) - min(sent))
        yield dict(frame=frame, first_send_us=min(sent), last_send_us=max(sent),
                   available_us=max(at for _, at, _ in reports),
                   stretch_us=max(0, delta), missing=len(sent) - len(arrived))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    root = parser.parse_args().trace
    rows = sorted(measured(read(root, "pacing"), read(root, "feedback")),
                  key=lambda r: r["available_us"])
    if not rows:
        raise SystemExit("没有两片及以上的已结算原片记录")
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
