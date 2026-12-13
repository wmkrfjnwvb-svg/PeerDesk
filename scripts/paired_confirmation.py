"""核对第一份实到补确认之前的逐包证据，只用于同一世界的双臂诊断。"""
import argparse
import csv
from pathlib import Path
import sys


def read(directory, name):
    with (directory / (name + ".csv")).open(encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f, strict=True))
    seqs = [int(r["seq"]) for r in rows]
    if len(seqs) != len(set(seqs)):
        raise ValueError(f"{directory.name}/{name} 有重复序号")
    return rows


def prior(t, until):
    return t != "NA" and int(t) <= until


def snapshot(directory, feedback, until):
    sent = [r for r in read(directory, "pacing") if prior(r["at_us"], until)]
    seqs = {r["seq"] for r in sent}
    arrived = [r for r in read(directory, "arrivals") if r["seq"] in seqs]
    # 按生成时刻核对包的内容，按处理时刻核对更早到达的其他回执。
    reports = [{k: v for k, v in r.items() if k not in ("processed_us", "oldest_before", "scheduled")}
               for r in feedback if prior(r["generated_us"], until)]
    processed = [r for r in feedback if prior(r["processed_us"], until - 1)]
    return sent, arrived, reports, processed


def compare(used, held):
    events = read(held, "withheld")
    if not events:
        raise ValueError("没有实到且隔离的补确认")
    first = min(events, key=lambda e: int(e["arrived_us"]))
    seq, at = first["seq"], int(first["arrived_us"])
    left, right = (read(d, "feedback") for d in (used, held))
    earlier = [r for r in left if r["reason"] == "confirmation" and prior(r["processed_us"], at)]
    match = [r for r in right if r["seq"] == seq and r["processed_us"] == "NA"]
    if len(earlier) != 1 or earlier[0]["seq"] != seq or int(earlier[0]["processed_us"]) != at or not match:
        raise ValueError("首个补确认不对应同一份实到报告")
    event = earlier[0]
    if int(event["generated_us"]) > at:
        raise ValueError("生成时钟晚于实到时钟")
    a, b = snapshot(used, left, at), snapshot(held, right, at)
    for name, x, y in zip(("发包", "到达", "反馈生成", "反馈处理"), a, b):
        if x != y:
            raise ValueError(f"首份实到补确认前的{name}记录已经分歧")
    return seq, at, event["floor"], event["wire_bytes"], len(a[0]), len(a[1]), len(a[2])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("used", type=Path)
    parser.add_argument("held", type=Path)
    args = parser.parse_args()
    try:
        row = compare(args.used, args.held)
    except (KeyError, OSError, csv.Error, ValueError, TypeError) as error:
        parser.error(str(error))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("seq,arrived_us,floor,wire_bytes,sent,arrivals_from_sent,reports".split(","))
    writer.writerow(row)


if __name__ == "__main__":
    main()
