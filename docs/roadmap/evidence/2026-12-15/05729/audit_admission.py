"""只读复核种子 4，使用原回放的等待边界和严格计分器。"""
import csv
import gzip
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
BOUNDS = HERE.parent / "05719/bounds"
sys.path.insert(0, str(BOUNDS))
from late import KEY, longest
from measure import require
from score import control, equal, frozen, load, lost

# 首个交网差异、最长等待 µs、对横带退/进、对冻结退。
CASES = {
    "credit": (83, 373872, 8, 9, 8),
    "symbol": (973, 365605, 5, 14, 5),
    "suffix": (6, 661319, 10, 8, 8),
    "budget": (984, 349203, 4, 15, 4),
    "fit": (974, 355008, 8, 8, 6),
    "reserve": (974, 356723, 0, 2, 0),
    "share": (974, 356723, 0, 2, 0),
    "delayed": (974, 356723, 0, 2, 0),
}


def read(path):
    with gzip.open(path, "rt", encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def records(case):
    root, name = (BOUNDS, "burst-final-band") if case == "control" else (HERE, case)
    return {k: read(root / f"{name}-{k}.csv.gz")
            for k in ("pacing", "feedback", "arrivals", "opportunities", "frames")}


def long_wait(trace):
    with TemporaryDirectory() as temp:
        folder = Path(temp)
        for table in ("frames", "opportunities"):
            data = trace[table]
            with (folder / f"{table}.csv").open("w", newline="", encoding="utf-8") as f:
                writer = csv.DictWriter(f, fieldnames=list(data[0]))
                writer.writeheader()
                writer.writerows(data)
        return longest(folder)


def audit_calls(trace):
    before, target = (next(f for f in trace["frames"] if f["frame_id"] == key)
                      for key in ("198", "199"))
    slow = read(HERE / "slow.csv.gz")
    charges = read(HERE / "admission.csv.gz")
    reports = {r["seq"]: r for r in trace["feedback"]}
    ticks = [r for r in trace["opportunities"]
             if 13266534 < int(r["at_us"]) < int(target["captured_us"])]
    require(len(ticks) == 6, "缺少准入机会")
    for r in ticks:
        at = r["at_us"]
        require((r["decision"], r["queued_bytes"], r["recent_bytes"],
                 r["rate_window_bytes"]) == ("in_flight","0","12733","10432"), at)
        require(any(x["at_us"] == at and x["phase"] == "exit"
                    and x["function"].endswith("::recent_bytes")
                    and x["detail"] == "return=12733" for x in slow), at)
        row, = [x for x in charges if x["at_us"] == at and x["frame_id"] == "198"]
        require("request_only=false charged_bytes=12733" in row["detail"], at)
    require(int(ticks[-1]["at_us"]) - int(before["last_progress_us"]) == 99641,
            "独立进度仍在窗口内")
    require(any(x["function"] == "sim.draw" and x["feedback_seq"] == "462"
                and "hit=true" in x["detail"] for x in slow), "确认丢失")
    require(reports["463"]["processed_us"] == before["settled_us"] == "13485792",
            "反馈 463 未结算前帧")
    require(before["shown_us"] == "13382506" and target["captured_us"] == "13499865",
            "前帧实显或采集时刻变化")
    require(any(x["seq"] == "984" and x["arrived_us"] == target["shown_us"] == "13624329"
                for x in trace["arrivals"]), "首次补片未触发显示")
    print("六次阻塞，前帧每次计入 12733 B。采集前 233331 µs，采集后 124464 µs")
    for case in ("activity", "audit"):
        equal({KEY: control[KEY]}, load(HERE / f"{case}.csv"))


def request_impact():
    rows = read(HERE / "admission.csv.gz")
    ticks = read(HERE / "audit-opportunities.csv.gz")
    charges = {}
    held = {}
    for row in rows:
        facts = dict(item.split("=") for item in row["detail"].split())
        at = row["at_us"]
        size = int(facts["charged_bytes"])
        charges[at] = charges.get(at, 0) + size
        if facts["request_only"] == "true":
            held[at] = held.get(at, 0) + size
    relevant = []
    for row in ticks:
        at = row["at_us"]
        total = int(row["recent_bytes"])
        require(charges.get(at, 0) == total, f"{at} 逐帧与总数不符")
        limit = max(int(row["rate_window_bytes"]), int(row["frame_floor_bytes"]))
        if row["decision"] == "in_flight" and total - held.get(at, 0) <= limit < total:
            require(row["pacer_busy"] == row["input_slot_busy"]
                    == row["awaiting_input_receipt"] == "false", "还有其他阻塞")
            relevant.append(int(at))
    require(len(held) == 8 and relevant == [24833085, 27799722], "单靠请求延长的占用不同")
    print("仅请求续期的 8 拍中，扣除此项能解除在途阻塞的时刻 µs", *relevant)


def savings(base, trial, case):
    old = {f["frame_id"]: f for f in base["frames"]}
    changed = []
    for row in trial["frames"]:
        key = row["frame_id"]
        prev = old[key]
        for field in ("captured_us", "payload_bytes", "media_bytes", "luma_psnr_db"):
            require(row[field] == prev[field], f"第 {key} 帧 {field} 不同")
        fee = int(row["parity_bytes"]) - int(prev["parity_bytes"])
        retry = int(row["retry_bytes"]) - int(prev["retry_bytes"])
        if fee or retry:
            changed.append((int(key), fee, retry))
    expected = [(199, -268, 134)]
    if case in {"reserve", "share"}:
        expected.append((387, -92, 92))
    require(changed == expected, "包体差异不同")
    for a, b in zip(base["pacing"], trial["pacing"], strict=True):
        for field in ("seq", "frame", "kind", "fragment"):
            require(a[field] == b[field], f"第 {a['seq']} 包身份改变")
    print("逐帧校验/补片字节变化", changed)


def gates():
    for name, count, regression_seed, n in [
        ("reserve", 4, 2, 6), ("share", 8, 5, 5), ("delayed", 10, 7, 9)
    ]:
        batch = load(HERE / f"{name}-gate.csv")
        require(KEY in batch and len(batch) == count, name)
        errors = {}
        for key, row in batch.items():
            bad = lost({key: control[key]}, {key: row})
            if bad:
                errors[int(row["seed"])] = len(bad)
        require(errors == {regression_seed: n}, f"{name} 门槛不同 {errors}")
        print(name, "已验场次、退步种子与项数", count, errors)
    for case in ("base5", "base7", "ledger"):
        result = load(HERE / f"{case}-gate.csv")
        equal({k: control[k] for k in result}, result)


def audit_withdrawal():
    def table(folder, name, key="seq"):
        return {r[key]: r for r in read(HERE / folder / (name + ".csv.gz"))}

    a, b = "base-7", "delayed-7"
    f = table(a, "feedback")
    require("120:5" in f["304"]["scheduled"].split("|"), "未批准补片")
    require("624:11630250" in f["305"]["arrivals"].split("|"), "缺少原片回报")
    p, q = table(a, "pacing"), table(b, "pacing")
    require((p["624"]["kind"], p["624"]["frame"], p["624"]["fragment"]) ==
            ("original", "120", "5"), "原片身份错误")
    require(int(p["643"]["at_us"]) > int(f["305"]["processed_us"]), "撤销时补片已经出队")
    require((p["643"]["fragment"], q["643"]["fragment"]) == ("5", "9"), "替换身份不同")
    require(table(b, "feedback")["308"]["processed_us"] == "NA", "反馈未丢")
    for folder in (a, b):
        require(table(folder, "frames", "frame_id")["120"]["shown_us"] == "11715597",
                "本帧实显时刻不同")


def main():
    base = records("control")
    require(long_wait(base) == (357795, 13266534, 199), "原最长等待不同")
    audit_calls(base)
    request_impact()
    gates()
    audit_withdrawal()
    for case, (first, delay, regression, gain, older) in CASES.items():
        trial = records(case)
        changed = next(a["seq"] for a, b in zip(base["pacing"], trial["pacing"]) if a != b)
        require(changed == str(first), f"{case} 首包偏差")
        candidate = load(HERE / f"{case}.csv")
        require(set(candidate) == {KEY}, f"{case} 世界不同")
        baseline = {KEY: control[KEY]}
        metrics = (len(lost(baseline, candidate)), len(lost(candidate, baseline)),
                   len(lost({KEY: frozen[KEY]}, candidate)))
        require(metrics == (regression, gain, older), f"{case} 退进变化 {metrics}")
        if not regression:
            savings(base, trial, case)
        peak = long_wait(trial)
        require(peak[0] == delay, f"{case} 最长等待不同")
        print(case, "首个不同包、最长等待 µs、对横带退/进、对冻结退", changed, delay, *metrics)

if __name__ == "__main__":
    main()
