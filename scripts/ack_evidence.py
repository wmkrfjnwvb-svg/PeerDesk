"""按真实帧号核对已结算 timeout/skipped。只在指定的仿真观察窗内解释 NA。"""

import argparse
from collections import defaultdict
import csv
from pathlib import Path
import sys

STATES = ("not_generated", "unprocessed", "late", "negative", "timely")


def bit(floor, delivered, frame):
    """同 Feedback::confirms 的 u32 回绕。未覆盖的帧没有明示否定。"""
    if not all(0 <= value < 2**32 for value in (floor, delivered, frame)):
        raise ValueError("帧号或送达掩码超出 u32")
    age = (floor - frame) % 2**32
    return (delivered >> age) & 1 if age < 32 else None


def rows(folder, table, fields):
    path = folder / (table + ".csv")
    fields = fields.split()
    seen = set()
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream)
        if not set(fields) <= set(reader.fieldnames or []):
            raise ValueError(f"{path} 缺少必要列")
        for row in reader:
            key = int(row[fields[0]])
            if key in seen or None in row or None in row.values():
                raise ValueError(f"{path} 第 {reader.line_num} 行重复或不完整")
            seen.add(key)
            yield row


def visible(value, end):
    return None if value == "NA" or int(value) > end else int(value)


def receipts(reports, frame, encoded, settled):
    matches = []
    for seq, generated, processed, floor, mask in reports:
        confirmed = bit(floor, mask, frame)
        if confirmed is not None and generated >= encoded:
            matches.append((seq, generated, processed, floor, mask, confirmed))
    # 生成顺序与发端实际处理顺序可不同。只用首次处理的覆盖位判断回执。
    first = min((r for r in matches if r[2] is not None), key=lambda r: r[2], default=None)
    seq, generated, processed, floor, mask, confirmed = first or (None,) * 6
    count = sum(r[1] <= settled for r in matches)
    at = "unprocessed" if count else "not_generated"
    status = "unprocessed" if matches else "not_generated"
    if processed is not None:
        if processed > settled:
            status = "late"
        else:
            at = status = "timely" if confirmed else "negative"
    return dict(at_settlement=at, status=status, generated_by_settle=count,
                first_generated_us=min((r[1] for r in matches), default=None),
                processed_seq=seq, processed_generated_us=generated, processed_us=processed,
                floor=floor, delivered=mask, bit=confirmed)


def analyze(folder, end):
    # 正向数据报和反向回执各有自己的序号。探测包不属于画面帧。
    packets = {}
    sent, arrivals = defaultdict(int), defaultdict(list)
    for p in rows(folder, "pacing", "seq frame kind at_us"):
        if int(p["at_us"]) <= end:
            frame = None if p["kind"] == "probe" else int(p["frame"])
            packets[int(p["seq"])] = frame
            sent[frame] += 1
    for p in rows(folder, "arrivals", "seq arrived_us"):
        when = visible(p["arrived_us"], end)
        if when is not None:
            if int(p["seq"]) not in packets:
                raise ValueError(f"{folder} 实收包无同序号的出队记录")
            arrivals[packets[int(p["seq"])]].append(when)

    reports = [(int(r["seq"]), int(r["generated_us"]), visible(r["processed_us"], end),
                int(r["floor"]), int(r["delivered"]))
               for r in rows(folder, "feedback", "seq generated_us processed_us floor delivered")
               if int(r["generated_us"]) <= end]
    counts = dict.fromkeys(("ack", "ack_unshown", "open", "timeout", "timeout_shown",
                            "skipped", "skipped_shown", *STATES), 0)
    details = []
    for r in rows(folder, "frames", "frame_id encoded_us settled_us verdict shown_us"):
        frame, encoded = int(r["frame_id"]), int(r["encoded_us"])
        if encoded > end:
            continue
        settled = visible(r["settled_us"], end)
        shown = visible(r["shown_us"], end)
        if settled is None:
            counts["open"] += 1
            continue
        verdict = r["verdict"]
        if verdict not in ("timeout", "skipped", "ack") or settled < encoded:
            raise ValueError(f"{folder} 帧 {frame} 结算无效")
        counts[verdict] += 1
        if verdict == "ack":
            counts["ack_unshown"] += shown is None
            continue
        counts[verdict + "_shown"] += shown is not None
        evidence = receipts(reports, frame, encoded, settled)
        counts[evidence["status"]] += 1
        times = arrivals[frame]
        details.append(dict(frame_id=frame, verdict=verdict, settled_us=settled, shown_us=shown,
                            sent=sent[frame], arrived=len(times),
                            arrived_by_settle=sum(t <= settled for t in times), **evidence))
    return counts, details


def worlds(roots):
    # 兄弟目录还可能是汇总输出，只认直接持有回执表的会话。
    names = [{p.parent.name for p in root.glob("*/feedback.csv")} for root in roots]
    if not names[0] or any(s != names[0] for s in names[1:]):
        raise ValueError("缺少反馈表或两组世界不一致")
    return sorted(names[0])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--candidate", type=Path, help="与第一组按同名世界对照，独立统计帧号")
    parser.add_argument("--until-us", required=True, type=int, help="仿真共同截止微秒，含该刻")
    parser.add_argument("--frames", action="store_true", help="只输出逐个 timeout/skipped 的证据")
    args = parser.parse_args()
    sources = {"base": args.root}
    if args.candidate:
        sources["candidate"] = args.candidate
    if args.until_us < 0:
        parser.error("观察窗无效")
    result = []
    for world in worlds(sources.values()):
        for run, root in sources.items():
            counts, details = analyze(root / world, args.until_us)
            result.extend(dict(world=world, run=run, until_us=args.until_us, **row)
                          for row in (details if args.frames else [counts]))
    if result:
        writer = csv.DictWriter(sys.stdout, list(result[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(result)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, csv.Error) as error:
        sys.exit(f"输入检查失败 {error}")
