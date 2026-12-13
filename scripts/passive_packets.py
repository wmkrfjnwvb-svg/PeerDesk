"""离线对账。在一次决策之前，按发送时刻截取最近 500 ms，分开跨帧原片、同批三包与其他流量。"""

import argparse
from collections import Counter
import csv
import itertools
import json
from pathlib import Path
import runpy


# 分别沿用 media、cc::report 和 framecc 的时间与最少样本条件，不调整线上行为。
WINDOW = 500_000
TICK = 250
MIN_SPAN = 4_000
read_pacing = runpy.run_path(str(Path(__file__).with_name("pacing.py")))["read"]


def originals(packets, received):
    """跨帧可交付速率，包含帧间真实空档。低值也可能只是应用发得少。"""
    rows = [p for p in packets if p.kind == "original" and received.get(p.seq) is not None]
    total = sum(p.wire_bytes for p in rows)
    if len({p.frame for p in rows}) < 3 or total < 2000:
        return None
    start, end = min(received[p.seq] for p in rows), max(received[p.seq] for p in rows)
    duration = rows[-1].at_us - rows[0].at_us
    if min(end - start, duration) < MIN_SPAN:
        return None
    head = max(p.wire_bytes for p in rows if received[p.seq] == start)
    tail = max(p.wire_bytes for p in rows if p.at_us == rows[-1].at_us)
    return min((total - head) * 8_000_000 // (end - start + TICK),
               (total - tail) * 8_000_000 // duration)


def triple(group, received):
    """只计一帧两原片和紧随的校验，拒绝重传、跨批及收包聚合。"""
    if ([p.kind for p in group] != ["original", "original", "parity"]
            or [p.fragment for p in group] != [0, 1, 0]
            or len({p.frame for p in group}) != 1
            or sum(p.wire_bytes for p in group) < 2000):
        return None
    a, b, c = group
    x, y, z = [received.get(p.seq) for p in group]
    if None in (x, y, z) or not x < y < z or z - x < MIN_SPAN:
        return None
    # 这里给出间隔速率，绝不直接用作链路容量。短间隔对时钟误差敏感。
    return dict(frame=a.frame, first_seq=a.seq, at_us=a.at_us, gaps_us=[y - x, z - y],
                bps=(b.wire_bytes + c.wire_bytes) * 8_000_000 // (z - x + TICK),
                slower_gap_bps=min(b.wire_bytes * 8_000_000 // (y - x + TICK),
                                   c.wire_bytes * 8_000_000 // (z - y + TICK)))


def read(wire, feedback, at):
    packets = [p for p in read_pacing(wire) if at - WINDOW < p.at_us < at]
    sent = {p.seq: p.at_us for p in packets}
    arrived, resolved = {}, {}
    rows = [r for r in csv.DictReader(feedback)
            if r["processed_us"] != "NA" and int(r["processed_us"]) < at]
    for r in sorted(rows, key=lambda row: int(row["processed_us"])):
        when = int(r["processed_us"])
        for mark in r["arrivals"].split("|"):
            if mark:
                seq, recv = mark.split(":")
                seq = int(seq)
                if seq in sent and sent[seq] <= when and seq not in resolved:
                    arrived[seq] = None if recv == "NA" else int(recv)
                    resolved[seq] = when
    samples = []
    for _, batch in itertools.groupby(packets, key=lambda p: p.batch):
        group = list(batch)
        sample = triple(group, arrived)
        if sample:
            sample["available_us"] = max(resolved[p.seq] for p in group)
            samples.append(sample)
    return dict(at_us=at, counts=Counter(p.kind for p in packets),
                pending=len(packets) - len(resolved), missing=list(arrived.values()).count(None),
                original_bps=originals(packets, arrived), passive=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("before_us", type=int, nargs="+")
    args = parser.parse_args()
    for cutoff in args.before_us:
        with (args.trace / "pacing.csv").open() as wire, (args.trace / "feedback.csv").open() as feedback:
            print(json.dumps(read(wire, feedback, cutoff)))


if __name__ == "__main__":
    main()
