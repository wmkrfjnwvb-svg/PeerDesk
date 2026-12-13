"""按实际出队时刻统计线上突发。--groups 逐组报告探测前后原片，时间相邻不证明因果。"""

import argparse
from collections import Counter, defaultdict, namedtuple
import csv
from pathlib import Path
import sys

Packet = namedtuple("Packet", "at_us batch seq kind group frame fragment wire_bytes rate_bps "
                               "queued_packets tokens_before tokens_ready tokens_after")
KINDS = {"probe", "original", "parity", "rtx"}


def read(stream):
    reader = csv.reader(stream)
    if next(reader, None) != list(Packet._fields):
        raise ValueError("pacing.csv 表头不符")
    last = None
    for row in reader:
        if len(row) != len(Packet._fields):
            raise ValueError(f"第 {reader.line_num} 行列数不符")
        p = Packet(*(v if i == 3 else None if i in (4, 5, 6) and v == "NA" else int(v)
                     for i, v in enumerate(row)))
        if (p.kind not in KINDS or p.wire_bytes <= 0 or p.at_us < 0
                or (p.kind == "probe") != (p.group is not None)
                or (p.kind == "original" and p.frame is None)):
            raise ValueError(f"第 {reader.line_num} 行包信息不完整")
        # 仿真 send_ready 每个出队包分配一个视频序号，按 u32 回绕。
        if not 0 <= p.seq < 2**32 or (last and p.seq != (last.seq + 1) % 2**32):
            raise ValueError(f"第 {reader.line_num} 行视频序号不连续")
        if last is None:
            valid = p.batch == 1
        elif p.batch == last.batch:
            valid = p.at_us == last.at_us and p[8:] == last[8:]
        else:
            valid = p.batch == last.batch + 1 and p.at_us >= last.at_us
        if not valid:
            raise ValueError(f"第 {reader.line_num} 行出队时刻或批次不一致")
        yield p
        last = p
    if last is None:
        raise ValueError("没有实际出队记录")


def analyze(stream):
    packets = list(read(stream))
    wire, batches, groups = defaultdict(Counter), Counter(), defaultdict(list)
    originals = Counter()
    for i, p in enumerate(packets):
        wire[p.at_us][p.kind] += p.wire_bytes
        batches[p.batch] += p.wire_bytes
        if p.kind == "probe":
            groups[p.group].append(i)
        if p.kind == "original":
            originals[p.at_us] += 1

    result = []
    for group, indices in groups.items():
        start, end = indices[0], indices[-1]
        head, tail = packets[start], packets[end]
        before = next((packets[i] for i in range(start - 1, -1, -1)
                       if packets[i].kind == "original"), None)
        after = next((packets[i] for i in range(end + 1, len(packets))
                      if packets[i].kind == "original"), None)
        resume = "unseen"
        if after:
            resume = ("batch" if after.batch == tail.batch else
                      "same_us" if after.at_us == tail.at_us else "later")
        inside = sum(p.kind == "original" for p in packets[start + 1:end])
        split = not inside and before and after and before.frame == after.frame
        tick = wire[tail.at_us]
        result.append(dict(
            group=group, first_us=head.at_us, last_us=tail.at_us, batch=tail.batch,
            probes=len(indices), probe_wire=sum(packets[i].wire_bytes for i in indices),
            prev_frame=before and before.frame, next_frame=after and after.frame,
            split_frame=before.frame if split else None,
            gap_us=after.at_us - before.at_us if split else None,
            resume=resume, resume_us=after and after.at_us,
            inside_original=inside, tail_original=originals[tail.at_us],
            tail_wire=sum(tick.values()), tail_probe_wire=tick["probe"],
            original_wire=tick["original"], parity_wire=tick["parity"], rtx_wire=tick["rtx"],
            batch_wire=batches[tail.batch], queued_packets=tail.queued_packets,
            tokens_before=tail.tokens_before, tokens_ready=tail.tokens_ready,
            tokens_after=tail.tokens_after))
    peak = max(wire, key=lambda t: sum(wire[t].values()))
    mixed = {t: sum(v.values()) for t, v in wire.items() if "probe" in v and "original" in v}
    return dict(packets=len(packets), groups=len(groups), total_wire=sum(batches.values()),
                probe_wire=sum(g["probe_wire"] for g in result), peak_us=peak,
                peak_wire=sum(wire[peak].values()), peak_batch_wire=max(batches.values()),
                mixed_ticks=len(mixed), peak_mixed_us=max(mixed, key=mixed.get, default=None),
                peak_mixed_wire=max(mixed.values(), default=0),
                split_groups=sum(g["split_frame"] is not None for g in result)), result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--groups", action="store_true")
    parser.add_argument("traces", nargs="+", type=Path)
    args = parser.parse_args()
    writer = None
    for path in args.traces:
        try:
            with path.open(newline="", encoding="utf-8") as stream:
                summary, groups = analyze(stream)
        except (OSError, ValueError, csv.Error) as error:
            parser.error(f"{path} {error}")
        for row in groups if args.groups else [summary]:
            if writer is None:
                writer = csv.DictWriter(sys.stdout, ["world", *row], lineterminator="\n")
                writer.writeheader()
            writer.writerow(dict(world=path.parent.name, **row))


if __name__ == "__main__":
    main()
