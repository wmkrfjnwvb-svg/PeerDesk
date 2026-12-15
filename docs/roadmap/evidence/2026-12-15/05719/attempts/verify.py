"""按每次实际交网核对审批时刻。真实到达只供事后归类，不能参与发送端判断。"""

import csv
import sys
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
OLD = HERE.parent / "causes"
sys.path.insert(0, str(OLD))
from causes import read, require, save
from repair_audit import evidence, reports
from windows import events


def check_logs(base, live):
    files = list(base.iterdir())
    require(len(files) == 12, f"对照文件数不符 {base}")
    for file in files:
        require(
            events(file) == events(live / file.name),
            f"观察器改变结果 {live} {file.name}",
        )


def rows(folder):
    with (folder / "network.csv").open(newline="", encoding="utf-8") as stream:
        for row in csv.DictReader(stream):
            if row["function"] == "repair.evidence":
                yield row, dict(v.split("=", 1) for v in row["detail"].split())


def scheduled(folder):
    previous = {}
    for p in read(folder / "pacing.csv"):
        if p["kind"] not in ("original", "rtx"):
            continue
        key = (p["frame"], p["fragment"])
        if p["kind"] == "rtx":
            yield previous[key], p
        previous[key] = p


def option(value):
    return "None" if value is None else f"Some({value})"


def verify_attempt(row, detail, packet, feedback, observed):
    now, high, generated = feedback
    seq = packet["seq"]
    mark = observed.get(seq)
    status = evidence(mark, now, high, seq)
    arrived = mark[0] if mark and mark[0] <= now else None
    require(
        int(row["at_us"]) == now and row["media_seq"] == seq,
        "审批时间或上次交网身份不同",
    )
    require(
        detail["sent_us"] == packet["at_us"]
        and detail["reported_us"] == option(arrived),
        "交网或报告时刻不同",
    )
    require(
        detail["high"] == option(high if high >= 0 else None)
        and detail["coverage"].lower() == status,
        "报告覆盖不同",
    )
    require(
        detail["kind"] == ("Media" if packet["kind"] == "original" else "Retransmit"),
        "原包与补发身份不同",
    )
    return status, generated


def inspect(seed, folder):
    receipts = read(folder / "feedback.csv")
    pending, observed = reports(receipts)
    by_time = {
        r["processed_us"]: r["seq"] for r in receipts if r["processed_us"] != "NA"
    }
    arrived = {r["seq"]: int(r["arrived_us"]) for r in read(folder / "arrivals.csv")}
    decisions = {}
    raw = Counter()
    for item in read(folder / "debug.csv"):
        if item["event"] != "retry":
            continue
        fields = dict(x.split("=", 1) for x in item["detail"].split())
        if fields["sent_us"] != "NA":
            raw[
                item["at_us"],
                item["frame_id"],
                fields["fragment"],
                fields["sent_us"],
                fields["reason"],
            ] += 1
    calls = Counter()
    for row, detail in rows(folder):
        frame = row["frame_id"]
        reason = detail["reason"]
        calls[reason] += 1
        raw[
            row["at_us"],
            frame,
            detail["fragment"],
            detail["sent_us"],
            {"Schedule": "schedule", "TooEarly": "too_early"}[reason],
        ] -= 1
        require(row["feedback_seq"] == by_time[row["at_us"]], "反馈身份不符")
        if reason == "Schedule":
            decisions[(row["at_us"], frame, detail["fragment"])] = (row, detail)
    require(not any(raw.values()), "有交网时刻的审批不完整或重复")
    groups = defaultdict(Counter)
    counts = Counter()
    for packet, retry in scheduled(folder):
        frame, frag = retry["frame"], retry["fragment"]
        feedback = pending[f"{frame}:{frag}"].popleft()
        row, detail = decisions.pop((str(feedback[0]), frame, frag))
        status, generated = verify_attempt(row, detail, packet, feedback, observed)
        at = arrived.get(packet["seq"])
        require(at is None or at > generated, "请求生成前已到")
        outcome = (
            "lost"
            if at is None
            else "in_reverse_transit"
            if at < feedback[0]
            else "later"
        )
        counts[packet["kind"], status, outcome] += 1
        if status == "ahead":
            groups[(row["feedback_seq"], frame, packet["kind"])][outcome] += 1
    require(
        not decisions and calls["Schedule"] == sum(counts.values()),
        "审批和实际重传不一一对应",
    )
    expected = {
        (r["previous"], r["report"], r["actual"]): int(r["rtx"])
        for r in read(OLD / "requests.csv")
        if r["case"] == seed
    }
    require(counts == expected, f"{seed} 与离线归因不符")
    mixed = [g for g in groups.values() if g["lost"] and g["in_reverse_transit"]]
    return {
        "seed": seed,
        "approved": calls["Schedule"],
        "early": calls["TooEarly"],
        "ahead_groups": len(groups),
        "mixed_groups": len(mixed),
        "mixed_arrived": sum(g["in_reverse_transit"] for g in mixed),
        "mixed_lost": sum(g["lost"] for g in mixed),
        "mixed_later": sum(g["later"] for g in mixed),
    }


def run(base, live, dest):
    data = []
    for i in range(1, 13):
        seed = f"s{i}"
        check_logs(base / seed, live / seed)
        data.append(inspect(seed, live / seed))
    data.append(
        {
            "seed": "all",
            **{k: sum(row[k] for row in data) for k in data[0] if k != "seed"},
        }
    )
    save(dest, data)
    expected = HERE / "checks.csv"
    if expected.exists():
        require(expected.read_bytes() == dest.read_bytes(), "审批分布发生变化")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
