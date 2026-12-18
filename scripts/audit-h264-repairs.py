"""按实际审批时刻复查补片。到达时间只用于离线核对，不提供给发送策略。"""
import argparse
from collections import Counter
import csv
import gzip
from pathlib import Path
import sys


def table(path):
    with path.open(newline="", encoding="utf-8") as stream:
        yield from csv.DictReader(stream)


def scheduled(folder):
    arrivals = {int(r["seq"]): int(r["arrived_us"]) for r in table(folder / "arrivals.csv")}
    feedback = {r["seq"]: r for r in table(folder / "feedback.csv")}
    data = [p for p in (folder / "network.csv", folder / "network.csv.gz") if p.is_file()]
    if len(data) != 1:
        raise ValueError(f"{folder} 需要唯一一份完整的网络记录")
    opener = gzip.open if data[0].suffix == ".gz" else open
    with opener(data[0], "rt", encoding="utf-8", newline="") as stream:
        fields = next(csv.reader(stream))
        for field in ("step", "frame_id", "media_seq", "feedback_seq", "function", "at_us", "detail"):
            if field not in fields:
                raise ValueError(f"{folder} 缺少 {field}")
        for line in stream:
            if ",repair.evidence," not in line or "reason=Schedule" not in line:
                continue
            row = dict(zip(fields, next(csv.reader([line])), strict=True))
            if row["function"] != "repair.evidence":
                continue
            detail = dict(item.split("=", 1) for item in row["detail"].split())
            if detail["reason"] != "Schedule":
                continue
            sent = int(detail["sent_us"])
            at = int(row["at_us"])
            seq = int(row["media_seq"])
            arrived = arrivals.get(seq)
            report = feedback.get(row["feedback_seq"])
            created = int(report["generated_us"]) if report else None
            if arrived is None:
                state = "no_arrival_record"
            elif arrived < sent:
                raise ValueError(f"{folder} 包号或时钟不匹配 {seq}")
            elif created is not None and arrived < created:
                state = "before_feedback"
            elif arrived < at:
                state = "before_decision"
            elif arrived == at:
                state = "same_tick"
            else:
                state = "later"
            yield dict(step=row["step"], frame=row["frame_id"], fragment=detail["fragment"],
                       kind=detail["kind"], seq=seq, coverage=detail["coverage"],
                       feedback=row["feedback_seq"], sent_us=sent, generated_us=created,
                       arrived_us=arrived, decision_us=at, state=state)


def summary(folder):
    counts = Counter()
    for packet in table(folder / "pacing.csv"):
        if packet["kind"] == "rtx":
            counts["dispatched"] += 1
            counts["wire_bytes"] += int(packet["wire_bytes"])
    for row in scheduled(folder):
        counts["scheduled"] += 1
        if row["kind"] == "Media":
            counts["original"] += 1
            counts[row["state"]] += 1
            if row["coverage"] == "Ahead":
                counts["ahead"] += 1
                if row["state"] == "before_decision":
                    counts["ahead_in_return"] += 1
        else:
            counts["repeat"] += 1
    keys = ("scheduled", "dispatched", "wire_bytes", "original", "repeat", "before_feedback", "before_decision",
            "same_tick", "later", "no_arrival_record", "ahead", "ahead_in_return")
    return {k: counts[k] for k in keys}


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="单场目录或含 world_hash 和 trace 两列的索引")
    parser.add_argument("--details", action="store_true", help="单场逐次审批记录")
    parser.add_argument("--world", help="从索引中只查指定世界哈希")
    args = parser.parse_args()
    if args.world:
        if args.source.is_dir():
            parser.error("--world 需要索引文件")
        matches = [r for r in table(args.source) if r["world_hash"] == args.world]
        if len(matches) != 1:
            parser.error("该世界不存在或不唯一")
        args.source = args.source.parent / matches[0]["trace"]
    if args.details and not args.source.is_dir():
        parser.error("--details 只接受单场目录")
    if args.source.is_dir():
        rows = scheduled(args.source) if args.details else [summary(args.source)]
    else:
        rows = (dict(world_hash=r["world_hash"], **summary(args.source.parent / r["trace"]))
                for r in table(args.source))
    out = None
    for row in rows:
        if out is None:
            out = csv.DictWriter(sys.stdout, fieldnames=row.keys(), lineterminator="\n")
            out.writeheader()
        out.writerow(row)


if __name__ == "__main__":
    run()
