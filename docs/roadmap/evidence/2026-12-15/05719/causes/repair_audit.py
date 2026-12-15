"""按上一次实际交网的包序号核查重传。严格分开反馈当时的信息和事后到达真值。"""

import sys
from collections import Counter, defaultdict, deque
from pathlib import Path

from causes import Trace, read, require, waits
from pinpoint import archive, number, one, window


def reports(feedback):
    scheduled = defaultdict(deque)
    observed = {}
    high = -1
    processed = [r for r in feedback if r["processed_us"] != "NA"]
    require(
        len({r["processed_us"] for r in processed}) == len(processed),
        "同微秒反馈需要按调用编号核对",
    )
    for r in sorted(processed, key=lambda r: int(r["processed_us"])):
        now = int(r["processed_us"])
        for item in filter(None, r["arrivals"].split("|")):
            seq, stamp = item.split(":")
            require(seq not in observed, "重复报文需按各次观测时间判定")
            observed[seq] = now, stamp
            high = max(high, int(seq))
        for key in filter(None, r["scheduled"].split("|")):
            scheduled[key].append((now, high, int(r["generated_us"])))
    return scheduled, observed


def evidence(report, now, high, seq):
    if report and report[0] <= now:
        return "gap" if report[1] == "NA" else "received"
    return "ahead" if int(seq) > high else "unreported"


def audit(folder, frame=None):
    scheduled, observed = reports(read(folder / "feedback.csv"))
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in read(folder / "arrivals.csv")}
    last = {}
    result = Counter()
    for p in read(folder / "pacing.csv"):
        if p["kind"] not in ("original", "rtx") or frame and p["frame"] != frame:
            continue
        key = p["frame"] + ":" + p["fragment"]
        previous = last.get(key)
        last[key] = p
        if p["kind"] == "original":
            require(previous is None, "重复原片")
            continue
        seq = previous["seq"]
        now, high, generated = scheduled[key].popleft()
        require(int(previous["at_us"]) <= now <= int(p["at_us"]), "补发时序不符")
        state = evidence(observed.get(seq), now, high, seq)
        arrival = arrivals.get(seq)
        if arrival is None:
            outcome = "lost"
        elif arrival <= generated:
            outcome = "at_or_before_request"
        elif arrival < now:
            outcome = "in_reverse_transit"
        elif arrival == now:
            outcome = "same_time"
        else:
            outcome = "later"
        result[(previous["kind"], state, outcome)] += 1
    require(
        not any(
            items
            for key, items in scheduled.items()
            if frame is None or key.startswith(frame + ":")
        ),
        "有未出队补片，需单独复核撤单",
    )
    return result


def decision_pair(trace, rows):
    msg = one(trace.feedback, seq=235)
    high = max(int(item.split(":")[0]) for item in msg["arrivals"].split("|"))
    for frag in ("3", "11", "17", "29"):
        packets = [
            p
            for p in trace.sent
            if p["frame"] == "195" and p["fragment"] == frag and p["kind"] != "parity"
        ]
        original, retry = packets[:2]
        seq = original["seq"]
        verdict = one(
            (
                r
                for r in rows
                if r["function"] == "repair.decision"
                and number(r, "fragment") == int(frag)
            ),
            frame_id=195,
            feedback_seq=235,
        )
        report = one(rows, function="history.resolve", media_seq=seq)
        require(
            "reason: Schedule" in verdict["detail"]
            and verdict["at_us"] == msg["processed_us"],
            "审批变化",
        )
        yield {
            "request": 235,
            "generated_us": msg["generated_us"],
            "highest_seq": high,
            "decision_us": verdict["at_us"],
            "step": verdict["step"],
            "frame": 195,
            "fragment": frag,
            "original": seq,
            "sent_us": original["at_us"],
            "arrived_us": trace.arrive.get(seq, "NA"),
            "retry": retry["seq"],
            "retry_sent_us": retry["at_us"],
            "resolved_by": report["feedback_seq"],
            "resolved_us": report["at_us"],
        }


def switch(folder, dest):
    trace = Trace(folder, 11)
    require(waits(trace)[-1] == (189122, 10999890, 195), "切窗反例改变")
    packets = [p for p in trace.sent if p["frame"] == "195"]
    end = 11_189_012
    rank = set()
    duplicates = 0
    late = 0
    lost = 0
    hits = Counter()
    for p in sorted(packets, key=lambda p: trace.arrive.get(p["seq"], end + 1)):
        at = trace.arrive.get(p["seq"])
        if at is None or at > end:
            if p["kind"] == "rtx":
                lost += int(at is None)
                late += int(at is not None)
            continue
        key = (p["kind"] == "parity", p["fragment"])
        if key in rank:
            require(p["kind"] == "rtx", "非补发重复")
            duplicates += 1
        else:
            hits[p["kind"]] += 1
            rank.add(key)
        if at == end:
            require(p["seq"] == "1348" and p["kind"] == "parity", "触发包改变")
    count = sum(p["kind"] == "original" for p in packets)
    require(len(rank) == count, "独立分片数未对齐")
    rows = list(window(folder, 10999890, end))
    archive(dest, "decisions.csv", list(decision_pair(trace, rows)))
    q = one(rows, function="sim.queue", media_seq=1348)
    schedule = one(rows, function="sim.schedule", media_seq=1348)
    display = one(rows, function="display", media_seq=1348)
    require(
        int(display["at_us"]) == number(schedule, "arrival_us") == end, "触发显示未对齐"
    )
    yield {
        "frame": 195,
        "data_count": count,
        "original": hits["original"],
        "parity": hits["parity"],
        "rtx_new": hits["rtx"],
        "rtx_duplicate": duplicates,
        "rtx_late": late,
        "rtx_lost": lost,
        "seq": 1348,
        "sent_us": q["at_us"],
        "queue_us": number(q, "wait_us"),
        "depart_us": number(schedule, "depart_us"),
        "shown_us": end,
        "wait_us": number(display, "latency_us"),
    }


def run(front, cross, dest):
    data = []
    total = Counter()

    def record(case, counts):
        for (previous, state, outcome), n in sorted(counts.items()):
            data.append(
                {
                    "case": case,
                    "previous": previous,
                    "report": state,
                    "actual": outcome,
                    "rtx": n,
                }
            )

    for seed in range(1, 13):
        counts = audit(front / f"s{seed}")
        record(f"s{seed}", counts)
        total.update(counts)
    record("all12", total)
    record("new_with_old_195", audit(cross, "195"))
    archive(dest, "requests.csv", data)
    archive(dest, "switch.csv", list(switch(cross, dest)))


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
