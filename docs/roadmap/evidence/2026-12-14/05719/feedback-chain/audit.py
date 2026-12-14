"""只核对 ms-05719 的超时、关键帧和迟到回报。所有时间取自同一个仿真时钟。"""

import csv
import sys
from collections import Counter, defaultdict
from pathlib import Path

from ack_evidence import bit, rows


def require(condition, message):
    if not condition:
        raise ValueError(message)


def reports(path):
    return list(
        rows(path, "feedback", "seq generated_us processed_us floor delivered reason")
    )


def packet_log(path):
    return list(rows(path, "pacing", "seq at_us kind frame wire_bytes"))


def received(report, frame):
    return bit(int(report["floor"]), int(report["delivered"]), frame) == 1


def first_positive(replies, frame):
    processed = [r for r in replies if r["processed_us"] != "NA" and received(r, frame)]
    return min(processed, key=lambda r: int(r["processed_us"]), default=None)


def timeouts(frames, replies):
    groups = defaultdict(list)
    for row in frames:
        if row["verdict"] != "timeout":
            continue
        frame = int(row["frame_id"])
        expire = int(row["settled_us"])
        positive = first_positive(replies, frame)
        require(
            positive and int(positive["processed_us"]) > expire,
            "没有观察到迟到肯定回执",
        )
        earlier = [
            r for r in replies if int(r["generated_us"]) < expire and received(r, frame)
        ]
        require(
            earlier and all(r["processed_us"] == "NA" for r in earlier),
            "早期回报与归档不符",
        )
        groups[positive["seq"]].append(row)
    return groups


def interval_arrivals(group, replies, wire, arrivals):
    stop = int(group["generated_us"])
    start = max(
        int(r["generated_us"]) for r in replies if int(r["generated_us"]) < stop
    )
    # 同刻顺序如不清楚，禁止从区间反推触发者。
    require(
        not any(t in (start, stop) for t in arrivals.values()),
        "回报与到达同刻，需要事件序号",
    )
    return {p["frame"] for p in wire if start < arrivals.get(p["seq"], -1) < stop}


def matched_prefix(time_us, wire, other, replies, control):
    def before(rows_, col):
        return [r for r in rows_ if int(r[col]) < time_us]

    return before(wire, "at_us") == before(other, "at_us") and before(
        replies, "generated_us"
    ) == before(control, "generated_us")


def examine(seed, base, trial):
    frames = list(
        rows(base, "frames", "frame_id captured_us settled_us verdict shown_us key")
    )
    pending = {
        int(r["at_us"]): r for r in rows(base, "opportunities", "at_us pending_change")
    }
    replies, control = reports(base), reports(trial)
    groups = timeouts(frames, replies)
    if not groups:
        return
    wire, other = packet_log(base), packet_log(trial)
    arrivals = {
        p["seq"]: int(p["arrived_us"]) for p in rows(base, "arrivals", "seq arrived_us")
    }
    charged = set()
    for seq, expired in groups.items():
        start = min(int(r["settled_us"]) for r in expired)
        (key,) = [
            f["frame_id"]
            for f in frames
            if int(f["captured_us"]) == start and f["key"] == "true"
        ]
        require(key not in charged, "重复登记恢复关键帧")
        charged.add(key)
        (report,) = [r for r in replies if r["seq"] == seq]
        require(report["reason"] == "received", "反馈原因不同")
        seen = interval_arrivals(report, replies, wire, arrivals)
        require(seen == {key}, "本区间另有独立到达，不能唯一归因")
        billed = Counter()
        already_sent = 0
        for packet in wire:
            if packet["frame"] != key:
                continue
            size = int(packet["wire_bytes"])
            billed[packet["kind"]] += size
            if int(packet["at_us"]) < int(report["processed_us"]):
                already_sent += size
        require(
            set(billed) <= {"original", "parity", "rtx"} and billed["original"],
            "包类型不符",
        )
        ids = [int(r["frame_id"]) for r in expired]
        prefix = matched_prefix(start, wire, other, replies, control)
        # 首次分歧之后，即使帧号相同也不据此匹配另一次实验。
        later = first_positive(control, ids[0]) if prefix else None
        shown = sum(
            r["shown_us"] != "NA" and int(r["shown_us"]) < int(r["settled_us"])
            for r in expired
        )
        yield {
            "seed": seed,
            "timeout": "|".join(map(str, ids)),
            "expired_us": start,
            "shown_before": shown,
            "recovery_key": key,
            "source_pending": pending[start]["pending_change"],
            "receipt": seq,
            "generated_us": report["generated_us"],
            "processed_us": report["processed_us"],
            "original_B": billed["original"],
            "fec_B": billed["parity"],
            "retry_B": billed["rtx"],
            "before_receipt_B": already_sent,
            "same_prefix": int(prefix),
            "control_report": later["reason"] if later else "NA",
            "control_processed_us": later["processed_us"] if later else "NA",
        }


def main(baseline, negative):
    data = [
        r
        for i in range(1, 13)
        for r in examine(i, baseline / f"s{i}", negative / f"s{i}")
    ]
    require(
        len(data) == 8 and sum(1 + r["timeout"].count("|") for r in data) == 13,
        "超时集合不符",
    )
    writer = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
