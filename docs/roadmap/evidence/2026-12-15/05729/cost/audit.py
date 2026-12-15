"""仅读分支内的脱敏仿真摘录。特征在观察编码结果前计算。"""
import gzip
import sys
from collections import Counter, defaultdict
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from audit_coordination import control, load, lost, read, require, waits

KEY = "1394dadc6e7c10ad"


def forecast():
    totals = defaultdict(Counter)
    rows = read(HERE / "inputs.csv.gz")
    universe = load(HERE.parent / "reviewed-gate.csv")
    require({x["world"] for x in rows} == universe.keys(), "输入世界不同")
    memory = {}
    history = {}
    for r in rows:
        world = r["world"]
        if r["key"] == "1":
            memory[world] = {}
            history[world] = None
            continue
        require(r["sampled"] == "1", "必须有已接受的单步试算")
        frame, qp, raw, limit = (int(r[k]) for k in ("frame", "qp", "estimate", "limit"))
        last = history[world]
        nearby = last[2] if last and last[:2] == (frame - 1, qp + 1) else raw
        middle = (nearby + raw) // 2
        prior = memory[world].get(qp + 6)
        reserve = prior[0] if prior and prior[0] > prior[1] else 0
        estimates = [raw, middle, max(middle, reserve)]
        if world == KEY and frame == 214:
            require(estimates == [1653, 1420, 8828], "第 214 帧预测不同")
        actual = int(r["actual"])
        for method, prediction in enumerate(estimates):
            totals[world == KEY, method].update(
                n=1, error=abs(prediction - actual),
                hits=int(prediction > limit and actual > limit),
                misses=int(prediction <= limit < actual),
                alarms=int(actual <= limit < prediction))
        history[world] = (frame, qp, actual)
        memory[world][qp] = actual, limit
    expected = [
        [(839, 2125304, 0, 32, 0), (839, 1653647, 0, 32, 2), (839, 1657282, 4, 28, 4)],
        [(44, 75073, 0, 2, 0), (44, 59429, 0, 2, 1), (44, 57680, 1, 1, 2)],
    ]
    for focal, triplet in enumerate(expected):
        for method, counts in enumerate(triplet):
            s = totals[bool(focal), method]
            require(tuple(s[k] for k in ("n", "error", "hits", "misses", "alarms")) == counts,
                    "成本模型复算变化")
            print("种子9" if focal else "其余19场", ["原估算", "相邻校准", "风险预留"][method],
                  "样本、绝对误差均值B、检出、漏报、误报", s["n"], s["error"] // s["n"],
                  s["hits"], s["misses"], s["alarms"])


def compare(name, gains, losses):
    trial = load(HERE / (name + ".csv"))
    baseline = {KEY: control[KEY]}
    require(set(trial) == {KEY}, "隔离世界不同")
    regressions = {field for _, field in lost(baseline, trial)}
    require(regressions == losses and len(lost(trial, baseline)) == gains, "严格逐项分数不同")
    print(name, "改善", gains, "退步", sorted(regressions))
    return trial[KEY]


def frames(name):
    return {r["frame_id"]: r for r in read(HERE / name / "frames.csv.gz")}


def check_defer():
    for name, captured, copies, frozen in [
        ("defer1", "20899791", "12858", {"picture_latency_p95_ms"}),
        ("latch", "21499785", "0", {"picture_latency_p95_ms", "sent_bytes", "shown_psnr_p10_mean"}),
    ]:
        r = compare(name, 5 if name == "defer1" else 6, frozen)
        f = frames(name)["214"]
        require(f["captured_us"] == captured and f["retry_bytes"] == copies, "首次提交时间或重传不同")
        with gzip.open(HERE / name / "encode.log.gz", "rt") as log:
            first = next(line for line in log if line.startswith("frame_id=214 "))
        require("outcome=defer_refine" in first and "estimated_wire=2923 available_wire=2358" in first,
                "扣除排队开销后首个判断不同")
        require(r["freezes"] == "1", "冻结不一致")


def time_samples(name):
    from tempfile import TemporaryDirectory
    with TemporaryDirectory() as path:
        folder = Path(path)
        raw = (HERE / name / "opportunities.csv.gz").read_bytes()
        (folder / "opportunities.csv").write_bytes(gzip.decompress(raw))
        return waits(SimpleNamespace(folder=folder, frames=list(frames(name).values())))


def check_tail():
    for name, count, p95 in [
        ("defer1", 252, 76078),
        ("single", 253, 75770),
        ("over", 253, 76078),
        ("history", 252, 76078),
        ("busy", 254, 76188),
    ]:
        samples = time_samples(name)
        require(len(samples) == count and samples[((count - 1) * 95 + 99) // 100][0] == p95,
                "实显等待不同")
        require((120555, 21499785, 215) in samples, "输入后的等待不同")
        print(name, "实显次数", count, "P95 µs", p95)
    compare("busy", 2, {"picture_latency_p95_ms", "sent_bytes", "retransmitted"})
    require(frames("busy")["254"]["captured_us"] == "24499755", "应及时接受新输入")
    compare("over", 5, {"picture_latency_p95_ms", "retransmitted"})
    compare("history", 5, {"picture_latency_p95_ms"})
    with gzip.open(HERE / "history" / "encode.log.gz", "rt") as log:
        lines = [line for line in log if line.startswith("frame_id=214 ")]
    require(len(lines) == 3 and all("estimated_wire=11490" in line and
            "center_bytes=1420 reserve_bytes=8828" in line for line in lines),
            "在线预留和旧日志推算不符")
    compare("single", 5, {"picture_latency_p95_ms"})
    for name, value in [("defer1", "1002"), ("single", "0")]:
        require(frames(name)["337"]["parity_bytes"] == value, "一次校验片开销不同")


def check_resume():
    import csv
    import hashlib
    with (HERE / "runs.csv").open() as source:
        for row in csv.DictReader(source):
            patch = gzip.decompress((HERE / (row["run"] + ".patch.gz")).read_bytes())
            require(hashlib.sha256(patch).hexdigest() == row["patch_sha256"], "补丁与记录不符")
    before = read(HERE / "history" / "pacing.csv.gz")
    wrong = read(HERE / "resume" / "pacing.csv.gz")
    a, b = next((a, b) for a, b in zip(before, wrong) if a != b)
    require((a["frame"], a["seq"], a["tokens_ready"], b["tokens_ready"]) ==
            ("37", "92", "4800", "1"), "误限发的第一包变化")
    with gzip.open(HERE / "resume" / "encode.log.gz", "rt") as log:
        lines = [line for line in log if line.startswith("frame_id=37 ")]
    require(sum("outcome=wait " in line or line.endswith("outcome=wait\n")
            for line in lines) == 6 and not any("defer_refine" in line for line in lines),
            "等待静止和预算暂缓混淆")
    compare("resume", 4, set("""
        fps_changes frames freezes keyframes max_wait_ms net_queue_dropped
        picture_latency_p50_ms picture_latency_p95_ms rate_cuts recoveries retransmitted
        sent_bytes shown_psnr_p10_mean shown_psnr_p10_min skipped stalls
    """.split()))


def check_decisions(name):
    before = read(HERE / "history" / "pacing.csv.gz")
    current = read(HERE / name / "pacing.csv.gz")
    a, b = next((a, b) for a, b in zip(before, current) if a != b)
    require((a["frame"], a["seq"], a["tokens_ready"], b["tokens_ready"]) ==
            ("214", "635", "4800", "1"), "暂缓后派发首次分歧不同")
    frame = [x for x in current if x["frame"] == "214"]
    require(sum(r["at_us"] == "20899791" for r in frame) == 1, "首轮连发不符")
    original = [int(r["fragment"]) for r in frame if r["kind"] == "original"]
    require(original == list(range(8)), "原片缺失或顺序变化")
    first = next(i for i, r in enumerate(frame) if r["kind"] == "rtx")
    print(name, "第一份重传前的原片数", sum(r["kind"] == "original" for r in frame[:first]))
    return first


GATES = [(1, 2, 0, 0), (12, 2, 0, 34), (16, 40, 7, 71)]


def check_gates():
    from gate import LINE, TARGET, frozen, review
    prior = load(HERE.parent / "reviewed-gate.csv")
    current = load(HERE / "gate.csv")
    require(next(iter(current)) == TARGET, "未从原始场景开始")
    for n, improvements, failures, historical in GATES:
        rows = dict(list(current.items())[:n])
        old = {k: control[k] for k in rows}
        base = {k: frozen[k] for k in rows}
        require(len(rows) == n, "缺少世界")
        if n == 12:
            require(rows.keys() == LINE, "同线路世界集合不同")
        counts = len(lost(rows, old)), len(lost(old, rows)), len(lost(base, rows))
        require(counts == (improvements, failures, historical), "累计分数变化")
        if not failures:
            review(rows)
        else:
            require(n == len(current), "发现退步后仍在扩大")
        print(n, "场，对横带进、退，对冻结退", *counts)
    require(len(current) == GATES[-1][0], "末轮记录不全")
    overlap = {k: prior[k] for k in current if k in prior}
    measured = {k: current[k] for k in overlap}
    print("上一研究分支", len(overlap), "场，进、退",
          len(lost(measured, overlap)), len(lost(overlap, measured)))



if __name__ == "__main__":
    forecast()
    check_defer()
    check_tail()
    check_resume()
    require(check_decisions("reason") == 2, "首个补片位置变化")
    compare("reason", 6, {"picture_latency_p95_ms"})
    require(check_decisions("order") == 8, "仍有同帧补片排在未发原片前")
    compare("order", 4, {"picture_latency_p50_ms", "picture_latency_p95_ms", "shown_psnr_p10_mean"})
    require(check_decisions("hold") == 8, "补片出队顺序不同")
    compare("hold", 4, {"picture_latency_p50_ms", "picture_latency_p95_ms", "shown_psnr_p10_mean"})
    sends = {r["seq"]: int(r["at_us"]) for r in read(HERE / "hold/pacing.csv.gz")}
    receipts = {r["seq"]: r for r in read(HERE / "hold/feedback.csv.gz")}
    debug = {r["seq"]: r["detail"].split() for r in read(HERE / "hold/debug.csv.gz")}
    previous, request = receipts["497"], receipts["498"]
    require(previous["arrivals"].startswith("635:") and request["arrivals"] == ""
            and request["scheduled"] == "214:1" and "queue_delay_us=0" in debug["498"],
            "审批依据不同")
    age = int(request["processed_us"]) - sends["636"]
    seen = int(previous["processed_us"]) - sends["635"]
    require((age, seen) == (56863, 108007), "缺片请求年龄或已确认原片的往返耗时变化")
    print("反馈 498 审批时原片年龄 µs", age, "上一片已知耗时 µs", seen)
    compare("clock", 4, {"picture_latency_p50_ms", "picture_latency_p95_ms", "rate_cuts",
                         "shown_psnr_p10_mean"})
    require(check_decisions("clock") == 7, "第 214 帧在 7 个原片后重传")
    paced = {r["seq"]: r for r in read(HERE / "clock/pacing.csv.gz")}
    received = {r["seq"]: r for r in read(HERE / "clock/feedback.csv.gz")}
    require(paced["642"]["fragment"] == "3" and
            int(received["507"]["processed_us"]) - int(paced["642"]["at_us"]) == 6336,
            "原片 3 的回报与重传间隔不同")
    compare("spread", 7, {"rate_cuts", "shown_psnr_p10_mean"})
    target = frames("spread")
    require(target["214"]["retry_bytes"] == "0" and target["214"]["queue_dropped"] == "0",
            "第 214 帧并未消除重传或队列丢包")
    require(target["214"]["shown_us"] == "21360477" and
            target["215"]["captured_us"] == "21433119", "静止期间的交付或开编时刻不同")
    with gzip.open(HERE / "spread" / "encode.log.gz", "rt") as log:
        first = next(line for line in log if line.startswith("frame_id=215 "))
    require("estimated_wire=6854 available_wire=1117" in first, "恢复后的预算记录不同")
    compare("recover", 6, {"picture_latency_p95_ms", "shown_psnr_p10_mean"})
    require(frames("recover")["215"]["captured_us"] == "21466452",
            "暂缓后的首个错误放行时刻不同")
    compare("keep", 6, {"picture_latency_p50_ms", "rate_cuts", "shown_psnr_p10_mean"})
    immediate = frames("keep")["215"]
    require(int(immediate["shown_us"]) - 21499785 == 33998, "首个新输入等待变化")
    parity = next(r for r in read(HERE / "spread/pacing.csv.gz") if r["seq"] == "647")
    latest = next(r for r in read(HERE / "spread/feedback.csv.gz") if r["seq"] == "521")
    expect = target["217"]
    require(parity["frame"] == "215" and parity["kind"] == "parity"
            and latest["arrivals"].startswith("647:") and "|" not in latest["arrivals"]
            and int(parity["at_us"]) < int(target["216"]["captured_us"])
            < int(latest["processed_us"]) < int(expect["captured_us"])
            and expect["queue_delay_us"] == "52383", "新输入后只有旧校验的时序不同")
    compare("phase", 6, {"rate_cuts"})
    with gzip.open(HERE / "phase" / "encode.log.gz", "rt") as log:
        rows = [dict(x.split("=", 1) for x in line.split()) for line in log if " outcome=encoded " in line]
    end = {r["frame_id"]: r for r in rows}
    require([end[n]["final_qp"] for n in ("216", "217")] == ["42", "45"], "滚动调粗幅度不同")
    require([int(end[n]["final_bytes"]) for n in ("341", "342", "343")] == [1672, 1033, 1931],
            "最后一次补清晰开销不同")
    rate = next(r for r in read(HERE / "phase/measures.csv.gz") if r["at_us"] == "32669504")
    require(rate["sample_bps"] == "183144" and rate["rate_after_bps"] == "320072",
            "不能丢弃有效降速样本")
    chosen = compare("pay", 6, set())
    before, after = frames("phase"), frames("pay")
    require(next(k for k, v in before.items() if after.get(k) != v) == "342",
            "两拍额度改变了更早的帧")
    require(after["342"]["queue_delay_us"] == "56052" and end["342"]["final_qp"] == "23",
            "前一版调档或排队值不同")
    with gzip.open(HERE / "pay/encode.log.gz", "rt") as log:
        changed = {r["frame_id"]: r for r in (
            dict(x.split("=", 1) for x in line.split()) for line in log if " outcome=encoded " in line)}
    require([(changed[k]["target"], changed[k]["final_qp"], changed[k]["final_bytes"])
             for k in ("341", "342", "343")] ==
            [("670", "25", "1672"), ("670", "24", "266"), ("670", "22", "1715")],
            "两拍额度与实际产出不符")
    require(after["214"] == target["214"] and chosen["rate_cuts"] == "4",
            "尾部保护或实际降速次数不同")
    samples = time_samples("pay")
    require(len(samples) == 255 and samples[((len(samples) - 1) * 95 + 99) // 100][0] == 75235,
            "最终实显等待不同")
    check_gates()
