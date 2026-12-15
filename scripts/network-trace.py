"""只读单场 trace 目录。用 --frame、--media、--feedback 查调用链，--compare 找首差。"""

import argparse
import csv
import gzip
import sys
from itertools import zip_longest
from pathlib import Path

HEADER = "trace_id,step,at_us,elapsed_ns,phase,call_id,parent_id,function,frame_id,media_seq,feedback_seq,detail"


def table(path):
    with path.open(encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def links(folder, frame):
    # 一条反馈可能覆盖多帧。保留其完整身份，不能把其中所有行为归因于被查帧。
    seqs = {r["seq"] for r in table(folder / "pacing.csv") if r["frame"] == frame}
    reports = set()
    for r in table(folder / "feedback.csv"):
        packets = {x.partition(":")[0] for x in r["arrivals"].split("|")}
        requested = {
            x.partition(":")[0]
            for k in ("progress", "nacks", "scheduled")
            for x in r[k].split("|")
        }
        if packets & seqs or frame in requested:
            reports.add(r["seq"])
    return seqs, reports


def rows(folder):
    plain = folder / "network.csv"
    zipped = folder / "network.csv.gz"
    if zipped.exists() and plain.exists():
        raise ValueError("同目录存在两份网络日志，无法确定所属批次")
    path = zipped if zipped.exists() else plain
    opener = gzip.open if path == zipped else open
    with opener(path, "rt", encoding="utf-8", newline="") as f:
        stream = csv.reader(f)
        if next(stream, None) != HEADER.split(","):
            raise ValueError("需要带调用编号的 network.csv")
        yield from stream


def timeline(stream):
    stack = []
    trace = None
    last_us = last_ns = 0
    count = 0
    for n, row in enumerate(stream, 1):
        tid, step, at, ns, phase, call, parent, name, frame, media, fb, _detail = row
        trace = trace or tid
        if tid != trace or int(step) != n or int(at) < last_us or int(ns) < last_ns:
            raise ValueError(f"第 {n} 条时间倒退、丢日志或混入其他会话")
        last_us, last_ns = int(at), int(ns)
        if phase == "enter":
            if step != call or parent != (stack[-1][0] if stack else "0"):
                raise ValueError(f"第 {n} 条父调用不符")
            stack.append((call, parent, name, frame, media, fb))
        elif phase == "exit":
            if not stack or stack[-1] != (call, parent, name, frame, media, fb):
                raise ValueError(f"第 {n} 条退出与入口不符")
        elif phase != "decision" or (call, parent) != (
            stack[-1][:2] if stack else ("0", "0")
        ):
            raise ValueError(f"第 {n} 条决策不属于活动调用")
        count += 1
        yield row, stack
        if phase == "exit":
            stack.pop()
    if not count or stack:
        raise ValueError("日志为空或在调用中截断")


def select(folder, args):
    seqs, feedback = links(folder, args.frame) if args.chain else (set(), set())
    for row, stack in timeline(rows(folder)):
        _, _, at, _, phase, _, _, name, frame, media, fb, _ = row
        if not args.calls and phase != "decision":
            continue
        if (
            args.frame
            and args.frame != frame
            and media not in seqs
            and fb not in feedback
        ):
            continue
        if (args.media and media != args.media) or (
            args.feedback and fb != args.feedback
        ):
            continue
        if args.function and args.function not in name:
            continue
        if int(at) < args.start or (args.end is not None and int(at) >= args.end):
            continue
        yield row, stack


def describe(item):
    if item is None:
        return "已经结束"
    row, stack = item
    tid, step, at, ns, phase, call, parent, name, frame, media, fb, detail = row
    path = " > ".join(entry[2].rsplit("/", 1)[-1] for entry in stack)
    return f"{tid} #{step} {at}us {ns}ns {phase} {call}/{parent} frame={frame} media={media} fb={fb} {path} [{name}] {detail}"


def identity(row, strict):
    if strict:
        return row[:3] + row[4:]
    # 实现重构可能新增内部调用，不应遮住第一份改变的决策。
    return [row[0], row[2], row[4], *row[7:]]


def compare(left, right, strict):
    count = 0
    for a, b in zip_longest(left, right):
        # 路径细节模式同时核对所有嵌套关系。系统时钟随负载变化，不能参与复现实验。
        if a is None or b is None or identity(a[0], strict) != identity(b[0], strict):
            print("首个差异")
            print("A", describe(a))
            print("B", describe(b))
            return 1
        count += 1
    if count == 0:
        raise ValueError("两侧都没有匹配的事件")
    print(f"逐条一致，共 {count} 条，已排除实际耗时")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--compare", type=Path)
    parser.add_argument("--frame")
    parser.add_argument("--media")
    parser.add_argument("--feedback")
    parser.add_argument(
        "--chain", action="store_true", help="同时包含该帧的媒体包及其关联反馈"
    )
    parser.add_argument("--function")
    parser.add_argument(
        "--calls", action="store_true", help="包含入口、出口，默认只看决策"
    )
    parser.add_argument("--start", type=int, default=0, help="起始仿真微秒，含")
    parser.add_argument("--end", type=int, help="结束仿真微秒，不含")
    parser.add_argument("--limit", type=int, help="只查看前 N 条，跳过后续校验")
    args = parser.parse_args()
    if args.chain and not args.frame:
        parser.error("--chain 需要 --frame")
    if args.limit is not None and (args.compare or args.limit < 1):
        parser.error("--limit 仅用于查看，必须为正")
    stream = select(args.folder, args)
    if args.compare:
        return compare(stream, select(args.compare, args), args.calls)
    for n, item in enumerate(stream, 1):
        print(describe(item))
        if n == args.limit:
            break
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, EOFError, csv.Error) as error:
        sys.exit(str(error))
