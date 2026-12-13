"""按反馈处理和帧发布的先后次序核对原片样本。只读单会话仿真，不用接收真值。"""
import argparse
import csv
from pathlib import Path
import runpy
import sys

rows = runpy.run_path(str(Path(__file__).with_name("ack_evidence.py")))["rows"]
MAX_REPORT_PACKETS = 1024


def audit(events, sent, reports, rtt_us, start_frame=None):
    if rtt_us <= 0:
        raise ValueError("往返时长必须为正")
    pending = {seq: item for seq, item in reports.items() if item[0] is not None}
    history = {}
    seen = set()
    start_us = 0 if start_frame is None else None
    published = set()
    previous = 0
    for now, kind, number in events:
        if now < previous:
            raise ValueError("发送端时间倒序")
        previous = now
        if kind == "feedback":
            processed, arrivals = pending.pop(number, (None, ""))
            if processed != now:
                raise ValueError(f"报告 {number} 未处理、重复或时刻不符")
            for entry in arrivals.split("|"):
                if not entry:
                    continue
                seq, received = entry.split(":")
                if seq in seen:
                    continue
                seen.add(seq)
                if seq not in sent:
                    raise ValueError(f"报告 {number} 无对应交网记录 {seq}")
                when, category = sent[seq]
                if when > now:
                    raise ValueError(f"报告 {number} 先于交网")
                if start_us is None or category != "original" or when < max(start_us, now - 2 * rtt_us):
                    continue
                if received != "NA" and int(received) < 0:
                    raise ValueError("接收时刻无效")
                history[when, int(seq)] = received == "NA"
                if len(history) > MAX_REPORT_PACKETS:
                    del history[min(history)]
        elif kind == "publish":
            frame = int(number)
            if start_us is None:
                if frame != start_frame:
                    continue
                start_us = now
            if frame in published:
                raise ValueError(f"重复发布帧 {frame}")
            published.add(frame)
            oldest = max(start_us, now - 2 * rtt_us)
            history = {key: hole for key, hole in history.items() if key[0] >= oldest}
            count = len(history)
            holes = sum(history.values())
            yield frame, now, count, holes, holes * 1000 // count if count else "NA"
        else:
            raise ValueError(f"未知事件 {kind}")
    if pending:
        raise ValueError("调试事件遗漏已处理的反馈")
    if not published:
        raise ValueError("没有找到对应的发布事件")


def timeline(folder):
    with (folder / "debug.csv").open(encoding="utf-8", newline="") as stream:
        for event in csv.DictReader(stream):
            kind = event["event"]
            if kind in ("publish", "feedback"):
                field = "frame_id" if kind == "publish" else "seq"
                yield int(event["at_us"]), kind, event[field]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--rtt-us", type=int, required=True)
    parser.add_argument("--from-frame", type=int)
    args = parser.parse_args()
    sent = {r["seq"]: (int(r["at_us"]), r["kind"])
            for r in rows(args.trace, "pacing", "seq at_us kind")}
    reports = {r["seq"]: (None if r["processed_us"] == "NA" else int(r["processed_us"]),
                          r["arrivals"])
               for r in rows(args.trace, "feedback", "seq processed_us arrivals")}
    results = list(audit(timeline(args.trace), sent, reports, args.rtt_us, args.from_frame))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("frame_id,published_us,reported_originals,holes,hole_permille".split(","))
    writer.writerows(results)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, csv.Error) as problem:
        sys.exit(f"原片证据不完整 {problem}")
