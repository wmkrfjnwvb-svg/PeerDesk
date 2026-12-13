"""离线检查原片送达。重叠区间只用于找反例，不能当作独立样本。"""

from argparse import ArgumentParser
from bisect import bisect_left
from collections import Counter, namedtuple
import csv
from pathlib import Path
import runpy
import sys

read_pacing = runpy.run_path(str(Path(__file__).with_name("pacing.py")))["read"]
Wire = namedtuple("Wire", "seq frame send size kind")
Window = namedtuple("Window", "start end first_us ready_us total offered delivered closed "
                              "target whole clean fresh parities raises")
# 使用旧策略的应用受限时钟、办公证据寿命和原片测量单位，不从世界读取。
IDLE, STALE, TICK, MIN_SPAN = 500_000, 2_000_000, 250, 4000


def observe(packets, answers, rates, since, include_large=False):
    """从完整短帧也可选部分已到的原片，显式区分宽松窗口与完整窗口。"""
    counts = Counter(p.frame for p in packets if p.kind == "original")
    clocks = [at for at, _ in rates]
    if clocks != sorted(clocks):
        raise ValueError("速率时钟乱序")
    seen = []
    for index, p in enumerate(packets):
        if p.kind != "original":
            continue
        if p.send < since or (counts[p.frame] > 2 and not include_large):
            seen.clear()
            continue
        at, recv = answers.get(p.seq, (None, None))
        if recv is None:
            continue
        if at < p.send:
            raise ValueError("回报早于发送")
        seen.append((index, p, at, recv))
        for begin in range(len(seen) - 3, -1, -1):
            group = seen[begin:]
            first_index, first, _, _ = group[0]
            ready = max(r[2] for r in group)
            age = ready - first.send
            if age > STALE:
                break
            send_span = p.send - first.send
            if first.frame == p.frame or send_span < MIN_SPAN:
                continue
            times = [r[3] for r in group]
            span = max(times) - min(times)
            if span < MIN_SPAN:
                continue
            total = sum(s.size for _, s, _, _ in group)
            tail = max(s.size for _, s, _, _ in group if s.send == p.send)
            head = max(s.size for _, s, _, r in group if r == min(times))
            offered = (total - tail) * 8_000_000 // send_span
            delivered = (total - head) * 8_000_000 // (span + TICK)
            closed = total * 8_000_000 // age
            idx = bisect_left(clocks, ready)
            if not idx:
                raise ValueError("没有处理该报告前的目标码率")
            target = rates[idx - 1][1]
            whole = len(group) == sum(counts[f] for f in range(first.frame, p.frame + 1))
            kinds = Counter(s.kind for s in packets[first_index:index + 1])
            clean = (whole and total >= 2000 and not kinds["rtx"] and not kinds["probe"]
                     and all(b[3] > a[3] and b[1].send - a[1].send < IDLE
                             for a, b in zip(group, group[1:])))
            raises = min(offered, delivered) * 7 // 10 > target
            yield Window(first.seq, p.seq, first.send, ready, total, offered, delivered,
                         closed, target, whole, clean, age < IDLE, kinds["parity"], raises)


def inputs(path):
    packets, answers, rates = [], {}, []
    if path.is_file():
        # 仅用于已有历史诊断补丁，R 最后一列为 0 表示没有到达时刻。
        with path.open() as stream:
            for row in csv.reader(stream):
                if row[0] == "G" and not rates:
                    rates.append((int(row[1]), int(row[2])))
                elif row[0] == "S":
                    seq, frame, sent, size = map(int, row[1:5])
                    kind = ("original" if frame else "parity" if row[5] == "Media"
                            else "rtx" if row[5] == "Retransmit" else "probe")
                    packets.append(Wire(seq, frame, sent, size, kind))
                elif row[0] == "R":
                    answers.setdefault(int(row[1]), (int(row[3]), int(row[5]) or None))
                elif row[0] == "M":
                    rates.append((int(row[2]), int(row[13])))
        if not packets or not rates or not answers:
            raise ValueError("未找到历史发包、速率或有效报告")
        return packets, answers, rates
    with (path / "pacing.csv").open() as stream:
        for p in read_pacing(stream):
            packets.append(Wire(p.seq, p.frame or 0, p.at_us, p.wire_bytes, p.kind))
    with (path / "feedback.csv").open() as stream:
        rows = (r for r in csv.DictReader(stream) if r["processed_us"] != "NA")
        for row in sorted(rows, key=lambda r: int(r["processed_us"])):
            for mark in filter(None, row["arrivals"].split("|")):
                seq, recv = mark.split(":")
                answers.setdefault(int(seq), (int(row["processed_us"]), None if recv == "NA" else int(recv)))
    with (path / "debug.csv").open() as stream:
        for row in csv.DictReader(stream):
            if row["event"] == "feedback":
                before, after = row["detail"].split()[0].removeprefix("bps=").split("->")
                if not rates:
                    rates.append((0, int(before)))
                rates.append((int(row["at_us"]), int(after)))
    if not packets or not rates or not answers:
        raise ValueError("未找到出队记录、反馈处理时钟或报告")
    return packets, answers, rates


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="历史 events.log 或带反馈报告和调试信息的目录")
    parser.add_argument("--since", type=int, default=0)
    parser.add_argument("--include-large", action="store_true")
    args = parser.parse_args()
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(Window._fields)
    out.writerows(observe(*inputs(args.source), args.since, args.include_large))


if __name__ == "__main__":
    main()
