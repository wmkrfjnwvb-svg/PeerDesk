"""从压缩明细重新找出提前过期和补片被挤掉的第一处分歧。"""
import gzip
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

from audit_admission import HERE, KEY, control, equal, load, lost, read, records, require
from gate import Result, review
from late import waits


def table(case, name):
    return read(HERE / case / (name + ".csv.gz"))


def first_change(a, b):
    return next((x, y) for x, y in zip(a, b) if x != y)


def early_expiry(seed, frame):
    before, after = f"base26-{seed}", f"verified26-{seed}"
    feedback = table(before, "feedback")
    a, b = first_change(feedback, table(after, "feedback"))
    clock = int(a["generated_us"])
    require(a["generated_us"] == b["generated_us"], "反馈生成时刻已变")
    require(int(a["floor"]) < frame <= int(b["floor"]), "首次差异不在结算")
    sent = {row["seq"]: row for row in table(before, "pacing")}
    received = []
    for row in table(before, "arrivals"):
        packet = sent[row["seq"]]
        if int(packet["frame"]) == frame and packet["kind"] != "parity":
            received.append((packet["kind"], int(packet["fragment"]), int(row["arrived_us"])))
    first, duplicate, useful = received[1:4]
    require(first[:2] == ("original", 1) and duplicate[:2] == ("rtx", 1)
            and useful[:2] == ("rtx", 2), "分片身份不同")
    require(any(int(row["generated_us"]) < first[2] and
                f"{frame}:1" in row["nacks"].split("|") for row in feedback),
            "在首发到达前未请求这一片")
    return clock, duplicate[2] - clock, useful[2] - clock


def check_timers():
    require(review(load(HERE / "verified-line.csv")) == Result("suite", 2, 34),
            "同线结果改变")
    base = load(HERE / "base26-gate.csv")
    equal({k: control[k] for k in base}, base)
    partial = load(HERE / "verified-gate.csv")
    bad = lost({k: control[k] for k in partial}, partial)
    require(len(partial) == 16 and len(bad) == 17 and {k for k, _ in bad} == set(base),
            "第一个扩大批次的退步清单不同")
    for seed, frame, expected in [
        (4, 131, (12200000, -39469, 13528)),
        (10, 167, (17080000, -36634, 13980)),
        (12, 128, (12300000, -45364, 5826)),
    ]:
        timing = early_expiry(seed, frame)
        require(timing == expected, f"种子 {seed} 补片与过期先后不同")
        print("种子、帧、过期检查、重复片和下一片相对时间 µs", seed, frame, *timing)


def check_priority():
    old = records("delayed")
    new = table("unified-4", "pacing")
    a, b = first_change(old["pacing"], new)
    require(a["seq"] == b["seq"] == "1158" and a["at_us"] == b["at_us"], "首处分歧不同")
    require((a["frame"], a["kind"], b["frame"], b["kind"]) ==
            ("226", "rtx", "227", "original"), "补片次序不同")
    require(int(a["queued_packets"]) - int(b["queued_packets"]) == 4, "队列差异不同")
    grants = [r for r in table("unified-4", "feedback") if r["seq"] == "545"]
    require(grants[0]["scheduled"] == "226:2|226:3|226:4|226:5", "审批不同")
    trial = load(HERE / "unified-gate.csv")
    base = {KEY: control[KEY]}
    require(len(lost(base, trial)) == 4 and len(lost(trial, base)) == 15, "单场计分改变")
    print("审批四片，序号", a["seq"], "由前帧补片变成了后帧首发")


def check_repair_window():
    require(review(load(HERE / "priority-line.csv")) == Result("suite", 2, 34),
            "修正次序后同线结果不同")
    batch = load(HERE / "priority-gate.csv")
    bad = lost({k: control[k] for k in batch}, batch)
    require(len(batch) == 16 and len(bad) == 11 and
            {batch[k]["seed"] for k, _ in bad} == {"4", "12"}, "扩大结果不同")
    for seed, seq, time, grants in [
        (4, "610", "20912535", {"516": "181:1", "517": "181:2"}),
        (12, "581", "17751191", {"470": "169:2|170:2"}),
    ]:
        case = f"priority26-{seed}"
        a, b = first_change(table(f"base26-{seed}", "pacing"), table(case, "pacing"))
        require(a["at_us"] == b["at_us"] == time and a["seq"] == b["seq"] == seq,
                "首次派发分歧不同")
        require((a["queued_packets"], b["queued_packets"]) == ("2", "1"),
                "补片排队数不同")
        recorded = {r["seq"]: r["scheduled"] for r in table(case, "feedback")}
        require(all(recorded[k] == ids for k, ids in grants.items()), "补片审批不同")
        print("种子、首个少一份预留的批次与包", seed, a["batch"], seq)


def freezes(case):
    with TemporaryDirectory() as temp:
        folder = Path(temp)
        name = "opportunities.csv"
        with gzip.open(HERE / case / (name + ".gz")) as src:
            (folder / name).write_bytes(src.read())
        trace = SimpleNamespace(folder=folder, frames=table(case, "frames"))
        return [item for item in waits(trace) if item[0] > 200_000]


def check_expiry():
    require(review(load(HERE / "horizon-line.csv")) == Result("suite", 2, 34),
            "分离窗口后同线结果不同")
    batch = load(HERE / "horizon-gate.csv")
    bad = lost({k: control[k] for k in batch}, batch)
    require(len(batch) == 16 and len(bad) == 4 and
            {k for k, _ in bad} == {"513f2901ec789db8"}, "扩大结果不同")
    base, trial = "base26-4", "horizon26-4"
    a, b = first_change(table(base, "pacing"), table(trial, "pacing"))
    require(a["seq"] == b["seq"] == "618" and a["queued_packets"] == "2"
            and b["queued_packets"] == "1", "等候队列首次变化不同")
    for case, gap, count in [(base, 31390, 16), (trial, 11031, 17)]:
        p = {x["seq"]: x for x in table(case, "pacing")}
        f = {x["seq"]: x for x in table(case, "feedback")}
        require(f["516"]["scheduled"] == "181:1" and "602:20896000" in f["518"]["arrivals"]
                and p["602"]["frame"] == "181" and p["602"]["fragment"] == "1",
                "补片及原片确认不匹配")
        data = [int(x["at_us"]) for x in p.values()
                if x["frame"] == "182" and x["kind"] == "original"]
        require(data[1] - data[0] == gap, "下一帧间距变化")
        late = freezes(case)
        require(len(late) == count, "按实显复算冻结数不同")
        print(case, "下一帧原片间距 µs 与冻结数", gap, count)


def check_restart():
    # 单场诊断只和同一世界比较，不作为新的扩大凭据。
    key = "513f2901ec789db8"
    base = {key: control[key]}
    for trial, spacing, waiting, drops in [
        ("restart", 31440, 201930, 4), ("sustain", 66666, 166704, 0)
    ]:
        case = trial + "26-4"
        rows = load(HERE / (trial + "-26.csv"))
        require(set(rows) == {key} and len(lost(base, rows)) == drops, "隔离比较不同")
        packets = [x for x in table(case, "pacing") if x["frame"] == "182"
                   and x["kind"] == "original"]
        require(int(packets[1]["at_us"]) - int(packets[0]["at_us"]) == spacing,
                "两份原片实际间距不同")
        queue = next(r for r in table(case, "network")
                     if r["function"] == "sim.queue" and r["media_seq"] == packets[1]["seq"])
        require(f"wait_us={waiting} " in queue["detail"], "第二份原片等待不同")
        require(("drop=true" in queue["detail"]) == (trial == "restart"), "丢弃判定不同")
        if trial == "sustain":
            require(lost(rows, base) == {(key, "net_queue_dropped"), (key, "sent_bytes")},
                    "改善指标不同")
            require(len(freezes(case)) == 16, "实显冻结数不同")
        print(trial, "原片间隔、第二原片排队 µs 和严格退步", spacing, waiting, drops)


def check_more():
    require(review(load(HERE / "steady-line.csv")) == Result("suite", 2, 34),
            "重新编译后同线结果不同")
    require(review(load(HERE / "steady-16.csv")) == Result("suite", 4, 74),
            "首个扩大组不同")
    batch = load(HERE / "steady-gate.csv")
    base = load(HERE / "base69-gate.csv")
    equal({k: control[k] for k in base}, base)
    bad = lost({k: control[k] for k in batch}, batch)
    require(len(batch) == 20 and len(bad) == 13 and {k for k, _ in bad} == set(base),
            "第二个扩大组不同")
    a, b = first_change(table("base26-6", "feedback"), table("steady26-6", "feedback"))
    require(a["seq"] == b["seq"] == "476" and a["floor"] == "162"
            and b["floor"] == "163", "第 163 帧结算不符")
    arrivals = {x["seq"]: int(x["arrived_us"]) for x in table("base26-6", "arrivals")}
    require(arrivals["572"] - arrivals["563"] == 257163 and
            arrivals["572"] < int(a["generated_us"]) < arrivals["575"],
            "第 163 帧到达顺序不同")
    after = load(HERE / "renew69-gate.csv")
    seed6 = "5591320589438eb6"
    equal({seed6: control[seed6]}, {seed6: after[seed6]})
    require(len(lost(base, after)) == 3, "两场复验结果不同")
    p, q = first_change(table("base26-9", "pacing"), table("steady26-9", "pacing"))
    require(p["seq"] == q["seq"] == "651" and p["queued_packets"] == "5"
            and q["queued_packets"] == "4", "种子 9 撤队位置不同")
    print("第二组首处分歧在种子 6 反馈 476 和种子 9 派发 651")


if __name__ == "__main__":
    check_timers()
    check_priority()
    check_repair_window()
    check_expiry()
    check_restart()
    check_more()
