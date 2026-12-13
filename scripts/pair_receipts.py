"""只用交网、已处理反馈列出单片原片和首片校验的到达间隔，供离线复查。"""
import argparse
from collections import Counter
import csv
from pathlib import Path
import sys

from service_replay import read

DELTA_UNIT_US = 250


def receipts(feedback):
    seen = {}
    processed = (r for r in feedback if r["processed_us"] != "NA")
    for report in sorted(processed, key=lambda r: int(r["processed_us"])):
        for entry in filter(None, report["arrivals"].split("|")):
            seq, at = entry.split(":")
            seen.setdefault(seq, (None if at == "NA" else int(at),
                                  int(report["processed_us"]), report["seq"]))
    return seen


def intervals(pacing, feedback):
    """枚举时序观测，不推断是否触发了容量恢复。"""
    received = receipts(feedback)
    counts = Counter(p["frame"] for p in pacing if p["kind"] == "original")
    for a, b in zip(pacing, pacing[1:]):
        if a["kind"] != "original" or b["kind"] != "parity" or counts[a["frame"]] != 1:
            continue
        if a["frame"] != b["frame"] or a["at_us"] != b["at_us"]:
            continue
        if (int(b["seq"]) - int(a["seq"])) % (1 << 32) != 1:
            continue
        first, last = received.get(a["seq"]), received.get(b["seq"])
        if not first or not last or first[0] is None or last[0] is None:
            continue
        gap = last[0] - first[0]
        size = int(b["wire_bytes"])
        rate = size * 8_000_000 // (gap + DELTA_UNIT_US) if gap > 0 else 0
        yield dict(frame=a["frame"], sent_us=int(a["at_us"]), original=a["seq"],
                   check=b["seq"], check_bytes=size, first_report=first[2],
                   last_report=last[2], split=int(first[2] != last[2]),
                   available_us=max(first[1], last[1]), gap_us=gap, bps=rate)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    root = parser.parse_args().trace
    data = sorted(intervals(read(root, "pacing"), read(root, "feedback")),
                  key=lambda row: row["available_us"])
    if not data:
        raise SystemExit("没有符合条件的成对反馈")
    writer = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)
