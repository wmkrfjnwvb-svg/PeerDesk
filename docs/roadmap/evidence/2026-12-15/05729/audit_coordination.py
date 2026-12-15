"""从压缩明细重新找出提前过期和补片被挤掉的第一处分歧。"""
import gzip
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

from audit_admission import HERE, KEY, control, equal, load, lost, read, records, require
from gate import Result, frozen, review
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


def sample_waits(case):
    with TemporaryDirectory() as temp:
        folder = Path(temp)
        name = "opportunities.csv"
        with gzip.open(HERE / case / (name + ".gz")) as src:
            (folder / name).write_bytes(src.read())
        trace = SimpleNamespace(folder=folder, frames=table(case, "frames"))
        return waits(trace)


def freezes(case):
    return [item for item in sample_waits(case) if item[0] > 200_000]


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


def check_tail():
    for case, n, rank, expected, cuts in [
        ("base26-9", 252, 239, (75235, 8933244, 97), [1, 127, 133, 178]),
        ("steady26-9", 251, 238, (76078, 6033273, 60), [1, 127, 133, 178, 334]),
    ]:
        samples = sample_waits(case)
        require(len(samples) == n and ((n - 1) * 95 + 99) // 100 == rank and
                samples[rank] == expected, "实显等待分位不同")
        last = int(table(case, "frames")[0]["link_bps"])
        decreases = []
        for row in table(case, "measures"):
            rate = int(row["rate_after_bps"])
            if rate < last:
                decreases.append(int(row["id"]))
            last = rate
        require(decreases == cuts, "目标降速时序不同")
        print(case, "等待数、P95 所在帧与等待 µs、降速样本", n, expected[2], expected[0], cuts)
    sample = next(x for x in table("steady26-9", "measures") if x["id"] == "334")
    require(sample["sample_bps"] == "185136" and sample["rate_after_bps"] == "319671",
            "最后一次采样不同")
    events = [x for x in table("steady26-9", "network")
              if x["function"] == "sim.link" and x["media_seq"] in {"939", "940"}]
    require(len(events) == 2 and all("rate_bps=Some(186000)" in x["detail"] for x in events),
            "承载两片的链路不同")


def check_queue():
    frame = "steady26-9"
    a = {x["frame_id"]: x for x in table(frame, "frames")}
    require((a["334"]["encoder_budget_bytes"], a["334"]["payload_bytes"]) == ("1475", "2183"),
            "第 334 帧开编预算与实际大小不同")
    p = {x["seq"]: x for x in table(frame, "pacing")}
    packets = ["939", "940", "941"]
    require({p[k]["at_us"] for k in packets} == {"31533018"} and
            [p[k]["kind"] for k in packets] == ["original", "original", "parity"] and
            sum(int(p[k]["wire_bytes"]) for k in packets) == 3447,
            "第 334 帧原片与校验派发不同")
    queue = {x["media_seq"]: x["detail"] for x in table(frame, "network")
             if x["function"] == "sim.queue"}
    for k, wait in zip([*packets, "942"], [48300, 99654, 144944, 129890], strict=True):
        require(f"wait_us={wait} " in queue[k], f"队列等待不同，包 {k}")
    require(p["942"]["frame"] == "335" and
            (204595, 31566351, 335) in sample_waits(frame), "第 335 帧的输入等待不同")
    for case, count, shown in [("base26-9", 12, "21613400"), (frame, 14, "21572205")]:
        stamps = sample_waits(case)
        require(sum(t > 75250 for t, _, _ in stamps) == count and
                (75235, 8933244, 97) in stamps and (76078, 6033273, 60) in stamps,
                "分位两侧的输入等待不同")
        f = next(x for x in table(case, "frames") if x["frame_id"] == "214")
        require(f["shown_us"] == shown, "第 214 帧实显时刻不同")
    print("第 334 帧首批 3447 B，下一原片排队 129890 µs，输入到实显 204595 µs")


def phase_quality(case, step):
    # 只复核该世界。阶段从零计起，时间积分和提取分位是两种独立指标。
    file = HERE.parents[4] / "crates/e2e/bench/ms144/worlds/1394dadc6e7c10ad.world"
    lines = file.read_text(encoding="utf-8").splitlines()
    require("fps 30" in lines and "phases 22" in lines, "阶段时钟变化")
    rows = sorted((int(r["shown_us"]), float(r["luma_psnr_db"]), int(r["frame_id"]))
                  for r in table(case, "frames") if r["shown_us"] != "NA")
    start, last, result = 0, [], []
    for line in lines:
        if line.startswith("phase."):
            end = start + int(line.split("frames=")[1]) * (1_000_000 // 30)
            samples = [(q, i) for t, q, i in rows if start <= t < end][::step] or last
            require(bool(samples), "阶段没有实显样本")
            result.append(sorted(samples)[(len(samples) - 1) // 10])
            start, last = end, samples[-1:]
    require(len(result) == 22, "阶段数不同")
    return result


def check_quality():
    for step, means in [(2, [17.837283, 17.830790]), (1, [17.827281, 17.821021])]:
        a, b = [phase_quality(case, step) for case in ("base26-9", "steady26-9")]
        require([round(sum(v for v, _ in rows) / len(rows), 6) for rows in (a, b)] == means,
                "阶段 P10 均值不同")
        require(a[:14] == b[:14] and all(i[0] > j[0] for i, j in zip(a[14:], b[14:])),
                "画质变化的首阶段或方向不同")
        if step == 2:
            require((a[14][1], b[14][1]) == (224, 240), "第二次滚动的分位样本变化")
        print("实显取样间隔、阶段 P10 均值", step, *means)
    for case, captured, budget in [("base26-9", "21666450", "161"),
                                    ("steady26-9", "21633117", "137")]:
        rows = {x["frame_id"]: x for x in table(case, "frames")}
        require((rows["214"]["encoder_budget_bytes"], rows["214"]["payload_bytes"]) ==
                ("160", "9158"), "积压前预算不同")
        require((rows["215"]["captured_us"], rows["215"]["encoder_budget_bytes"]) ==
                (captured, budget), "首个新采集不同")


def check_encode():
    # step_last_bytes 是最后一步的试算。只有 first_over_budget 在这里明确接受了这一步。
    rows = read(HERE / "reviewed-refine.csv.gz")
    require({r["world"] for r in rows} == set(load(HERE / "reviewed-gate.csv")),
            "补清晰记录与复跑世界不符")
    first = [r for r in rows if r["step_stop"] == "first_over_budget"]
    for sample, counts in [(rows, (1330, 50, 18)), (first, (883, 34, 14))]:
        above = [r for r in sample if int(r["final_bytes"]) > int(r["step_limit"])]
        require((len(sample), len(above), len({r["world"] for r in above})) == counts,
                "单步额度与编码大小的差异不同")
    worst = max(rows, key=lambda r: int(r["final_bytes"]) / int(r["step_limit"]))
    require((worst["world"], worst["frame_id"]) == ("1394dadc6e7c10ad", "214"),
            "实际大小与单步额度的最大比值变化")
    for case, target, qp, copies, copy_bytes in [
        ("base26-9", "215", "40", 16, 18414), ("steady26-9", "182", "41", 15, 17220)
    ]:
        enc = {r["frame_id"]: r for r in table(case, "encode")}
        r = enc["214"]
        require((r["kind"], r["step_stop"], r["step_last_bytes"], r["step_limit"],
                 r["final_bytes"], r["retry"]) ==
                ("Refine", "first_over_budget", "1653", "3212", "9152", "ineligible"),
                "首个过预算步的选择不同")
        require((enc["215"]["target"], enc["215"]["final_qp"]) == (target, qp),
                "后续变化帧编码目标或量化值不同")
        packets = [p for p in table(case, "pacing") if p["frame"] == "214"]
        for kind, count, wire in [("original", 8, 9414), ("parity", 2, 2400),
                                  ("rtx", copies, copy_bytes)]:
            batch = [p for p in packets if p["kind"] == kind]
            require(len(batch) == count and sum(int(p["wire_bytes"]) for p in batch) == wire,
                    "首发、校验或补发的交网字节不同")
    r = enc["334"]
    require((r["target"], r["allowed"], r["final_bytes"]) == ("1966", "2950", "2177"),
            "编码器目标、允许额度或输出变化")
    print("20 场中 1330 个限步补清晰帧，50 个编码结果大于单步额度，涉及 18 场")


def check_reviewed():
    seed6, seed9 = "5591320589438eb6", "1394dadc6e7c10ad"
    for trial, count in [("revalidate", 6), ("ordered", 4)]:
        pair = load(HERE / (trial + "-gate.csv"))
        require(set(pair) == {"513f2901ec789db8", seed9}, "隔离世界不同")
        bad = lost({k: control[k] for k in pair}, pair)
        require(len(bad) == count and {k for k, _ in bad} == {seed9}, "撤队复验不同")
    rows = load(HERE / "reviewed-gate.csv")
    for suffix, size, expected in [("line", 12, Result("suite", 2, 34)),
                                   ("16", 16, Result("suite", 4, 74))]:
        first = load(HERE / ("reviewed-" + suffix + ".csv"))
        require(len(first) == size and review(first) == expected, "复跑顺序或得分变化")
        equal(first, {k: rows[k] for k in first})
    prior = load(HERE / "steady-gate.csv")
    prior[seed6] = control[seed6]
    equal(prior, rows)
    base = {k: control[k] for k in rows}
    old = {k: frozen[k] for k in rows}
    bad = lost(base, rows)
    metrics = {"picture_latency_p95_ms", "rate_cuts", "shown_psnr_p10_mean"}
    require(len(rows) == 20 and bad == {(seed9, m) for m in metrics} and
            len(lost(rows, base)) == 9 and len(lost(old, base)) == len(lost(old, rows)) == 95,
            "20 场严格结果不同")
    print("累计 20 场对横带 9 进 3 退，种子 6 恢复，种子 9 停止扩大")


if __name__ == "__main__":
    check_timers()
    check_priority()
    check_repair_window()
    check_expiry()
    check_restart()
    check_more()
    check_tail()
    check_queue()
    check_quality()
    check_encode()
    check_reviewed()
