"""从 trace --departures 复算原帧容量骤降时已知的同窗交付，不使用未来的到达。"""
import argparse
from collections import Counter
import csv
from pathlib import Path
import sys

from ack_evidence import rows

FIELDS = ("frame processed_us first_recv_us last_recv_us frame_B rtx_B parity_B "
          "other_original_B probe_B all_B interleaved_repair_B interleaved_bps sample_bps delivered_bps capacity_before_bps").split()


def arrivals(reports, now):
    known = {}
    for report in reports:
        processed = report["processed_us"]
        if processed == "NA" or int(processed) > now:
            continue
        for item in filter(None, report["arrivals"].split("|")):
            seq, at = item.split(":")
            if at != "NA" and known.setdefault(seq, int(at)) != int(at):
                raise ValueError(f"序号 {seq} 到达时间冲突")
    return known


def rate(size, span):
    # FrameCc 先取整到字节每秒，再换算比特。
    return size * 1_000_000 // span * 8


def interval(measure, originals):
    if len(originals) != int(measure["arrived"]) or len(originals) < 2:
        raise ValueError(f"帧 {measure['id']} 确认的原片数不一致")
    start, first_size = min(originals, key=lambda pair: pair[0])
    end = max(at for at, _ in originals)
    size = sum(length for _, length in originals) - first_size
    if end <= start or end - start != int(measure["recv_us"]):
        raise ValueError(f"帧 {measure['id']} 接收跨度不一致")
    if rate(size, end - start) != int(measure["sample_bps"]):
        raise ValueError(f"帧 {measure['id']} 不能重建原始样本")
    return start, end, size


def explain(measure, packets, known):
    frame = measure["id"]
    # pacing.csv 是实际交网顺序。首尾按全部原片确定，丢失的原片也定义发送区间。
    originals, other = [], []
    sent = []
    for index, packet in enumerate(packets):
        kind = packet["kind"]
        own = kind == "original" and packet["frame"] == frame
        if own:
            sent.append(index)
        at = known.get(packet["seq"])
        if at is None:
            continue
        size = int(packet["wire_bytes"])
        if own:
            originals.append((at, size))
        else:
            other.append((index, at, kind, size))
    start, end, size = interval(measure, originals)
    extra = Counter()
    interleaved = 0
    for index, at, kind, length in other:
        if start < at <= end:
            extra[kind] += length
            if sent[0] < index < sent[-1] and kind in {"parity", "rtx"}:
                interleaved += length
    total = size + sum(extra.values())
    return dict(frame=frame, processed_us=measure["at_us"], first_recv_us=start,
                last_recv_us=end, frame_B=size, rtx_B=extra["rtx"], parity_B=extra["parity"],
                other_original_B=extra["original"], probe_B=extra["probe"], all_B=total,
                interleaved_repair_B=interleaved, interleaved_bps=rate(size + interleaved, end - start),
                sample_bps=measure["sample_bps"],
                delivered_bps=rate(total, end - start), capacity_before_bps=measure["capacity_before_bps"])


def inspect(folder):
    reports = list(rows(folder, "feedback", "seq processed_us arrivals"))
    packets = list(rows(folder, "pacing", "seq kind frame wire_bytes"))
    with (folder / "measures.csv").open(encoding="utf-8", newline="") as stream:
        for m in csv.DictReader(stream):
            if m["probe"] != "false" or m["verdict"] != "Capacity":
                continue
            if 2 * int(m["capacity_after_bps"]) < int(m["capacity_before_bps"]):
                yield explain(m, packets, arrivals(reports, int(m["at_us"])))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    writer = csv.DictWriter(sys.stdout, fieldnames=FIELDS, lineterminator="\n")
    writer.writeheader()
    writer.writerows(inspect(args.folder))


if __name__ == "__main__":
    main()
