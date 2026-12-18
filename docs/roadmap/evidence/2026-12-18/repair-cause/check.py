"""只读取合成轨迹。固定发送计划，检查补片对正向 FIFO 的占用。"""
from collections import Counter
import csv
import gzip
import hashlib
from pathlib import Path

HERE = Path(__file__).resolve().parent


def read(name):
    with gzip.open(HERE / (name + ".csv.gz"), "rt", newline="") as f:
        return list(csv.DictReader(f))


def replay(pacing, exclude):
    # 同一世界的两段链路均为零抖动、零随机丢包。与 core/src/sim.rs 一致，
    # 只对发送时已排队超过上限的包判丢，序列化耗时按整数微秒截断。
    actual, drops, busy, removed = {}, Counter(), 0, 0
    for p in pacing:
        at, size = int(p["at_us"]), int(p["wire_bytes"])
        if p["kind"] == "rtx" and int(p["frame"]) in exclude:
            removed += size
            continue
        start = max(busy, at)
        if start - at > 200_000:
            drops[p["frame"], p["kind"]] += 1
            continue
        rate = 12_000_000 if at < 2_000_000 else 6_000_000
        busy = start + size * 8_000_000 // rate
        actual[p["seq"]] = busy + 90_000
    return actual, drops, removed


def check():
    for line in (HERE / "trace.sha256").read_text().splitlines():
        expected, file = line.split()
        data = gzip.decompress((HERE / (file + ".gz")).read_bytes())
        assert hashlib.sha256(data).hexdigest() == expected, file
    pacing, decisions = read("pacing"), read("decisions")
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in read("arrivals")}
    reports = {r["seq"]: r for r in read("feedback")}
    frames = {r["frame_id"]: r for r in read("frames")}
    original = {(r["frame"], r["fragment"]): r["seq"] for r in pacing if r["kind"] == "original"}
    assert sum(p["kind"] == "rtx" for p in pacing) == 481
    assert sum(len(r["scheduled"].split("|")) for r in reports.values() if r["scheduled"]) == len(decisions) == 495
    first = [r for r in decisions if r["kind"] == "Media"]
    counts = Counter()
    for r in first:
        seq = r["seq"]
        assert original[r["frame"], r["fragment"]] == seq
        f = reports[r["feedback"]]
        assert f["generated_us"] == r["generated_us"] and f["processed_us"] == r["decision_us"]
        assert f'{r["frame"]}:{r["fragment"]}' in f["scheduled"].split("|")
        if seq in arrivals:
            assert int(f["generated_us"]) < arrivals[seq] < int(f["processed_us"])
            assert r["coverage"] == "Ahead"
            counts["arrived"] += 1
        else:
            counts["missing"] += 1
    assert counts == {"arrived": 439, "missing": 34}
    assert frames["35"]["shown_us"] == "NA" and frames["39"]["trigger_frame"] == "35"
    assert int(frames["39"]["shown_us"]) - 144 * (1_000_000 // 60) == 363_143
    for excluded, n, raw, size in [((), 66, 34, 0), ((31,), 42, 18, 28615),
                                    ((32,), 25, 1, 49544), ((31, 32), 0, 0, 78159),
                                    ((33, 34), 50, 34, 106258)]:
        actual, drops, removed = replay(pacing, excluded)
        if not excluded:
            assert actual == arrivals
        for row in pacing:
            if row["kind"] == "rtx" and int(row["frame"]) in excluded:
                seq = original[row["frame"], row["fragment"]]
                assert arrivals[seq] < int(row["at_us"])
        assert (sum(drops.values()), drops["35", "original"], removed) == (n, raw, size)
        print("移除帧", excluded, "省去字节", size, "排队丢包", n, "第35帧原片丢包", raw)
    with (HERE / "fixed-repairs.csv").open(newline="") as f:
        rows = list(csv.DictReader(f))
    with gzip.open(HERE.parent / "regression/ms/76038311.csv.gz", "rt") as f:
        base = {r["world_hash"]: r for r in csv.DictReader(f)}
    assert len(rows) == 144 and {r["world_hash"] for r in rows} == base.keys()
    assert all(r["scheduled"] == base[r["world_hash"]]["retransmitted"] for r in rows)
    assert all(int(r["original"]) == sum(int(r[k]) for k in
               ("before_feedback", "before_decision", "same_tick", "later", "no_arrival_record")) for r in rows)
    fields = ["scheduled", "dispatched", "original", "before_decision", "ahead_in_return"]
    totals = [sum(int(r[k]) for r in rows) for k in fields]
    assert totals == [45311, 45302, 43054, 30689, 30409]
    print("固定组", dict(zip(fields, totals)))


if __name__ == "__main__":
    check()
