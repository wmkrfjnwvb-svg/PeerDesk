"""从仓库根目录只读复核 10 个反例、三种逐包记录和同版 144 场。"""
import csv
import gzip
import hashlib
import io
import sys
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from score import equal, frozen, lost, require, v1


def records(name):
    with (HERE / name).open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def verify_packets(keys):
    # 同一世界的顺序与原文件一致。只去掉归档增加的首列，复核横带单场文件摘要。
    signed = records("same.csv")
    files = ("pacing", "arrivals", "feedback")
    expected = {(r["world_hash"], r["table"]): r for r in signed}
    require(len(signed) == len(expected) == len(keys) * len(files), "重复或缺失单场摘要")
    for name in files:
        with gzip.open(HERE / f"{name}.csv.gz", "rt", encoding="utf-8", newline="") as f:
            rows = csv.reader(f)
            header = next(rows)
            grouped = defaultdict(list)
            for key, *row in rows:
                grouped[key].append(row)
        require(grouped.keys() == keys and header[0] == "world_hash", f"{name} 世界不符")
        for key, data in grouped.items():
            stream = io.StringIO()
            writer = csv.writer(stream, lineterminator="\n")
            writer.writerow(header[1:])
            writer.writerows(data)
            digest = hashlib.sha256(stream.getvalue().encode()).hexdigest()
            ref = expected[key, name]
            require(len(data) == int(ref["rows"]) and digest == ref["sha256"], f"{name} {key} 记录不符")


def grouped(folder, name):
    groups = defaultdict(list)
    with gzip.open(folder / f"{name}.csv.gz", "rt", encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f):
            key = row.pop("world_hash")
            if name == "encode":
                row = dict(pair.split("=", 1) for pair in row["record"].split() if "=" in pair)
            groups[key].append(row)
    return groups


def verify_decisions(keys):
    # 只比较会改变执行结果的字段，忽略实机耗时、相同 QP 的试算原因等。
    rows = records("decisions.csv")
    require({r["world_hash"] for r in rows} == keys and len(rows) == len(keys), "缺失首差")
    fields = {
        "opportunities": "at_us decision",
        "encode": "at_us frame_id outcome selected final_qp final_bytes",
        "pacing": "at_us seq kind frame fragment wire_bytes rate_bps queued_packets",
    }
    for name, columns in fields.items():
        old = grouped(HERE.parent / "bridge/round144", name)
        new = grouped(HERE, name)
        require(old.keys() == new.keys() == keys, f"{name} 世界不符")
        for row in rows:
            key = row["world_hash"]
            a, b = next((x, y) for x, y in zip(old[key], new[key])
                        if any(x.get(c) != y.get(c) for c in columns.split()))
            if name == "opportunities":
                actual = b["at_us"], a["decision"], b["decision"]
                expected = row["opportunity_us"], row["old_decision"], row["restored_decision"]
            elif name == "encode":
                actual = (b["frame_id"], b["at_us"], a["at_us"], a["outcome"], b["outcome"],
                          a.get("estimated_wire", "-"), b.get("estimated_wire", "-"),
                          b.get("available_wire", "-"))
                expected = (row["frame"], row["at_us"], row["old_at_us"], row["old_outcome"],
                            "encoded", row["prior_quote"], row["new_quote"], row["available"])
            else:
                actual = b["seq"], b["at_us"], a["queued_packets"], b["queued_packets"]
                expected = row["first_packet"], row["band_at_us"], row["old_queued"], row["restored_queued"]
            require(actual == expected, f"{key} {name} 首差不符")
    frames = grouped(HERE, "frames")
    for row in rows:
        key = row["world_hash"]
        frame = next(f for f in frames[key] if f["frame_id"] == row["frame"])
        wire = int(frame["media_bytes"]) + int(frame["parity_bytes"])
        require(wire == int(row["new_wire"]) and frame["fps_cap"] == row["active_fps"],
                f"{key} 实际开销或帧率不符")


def verify_frame_214():
    baseline, final = records("frames-214.csv")
    packets = records("pacing-214.csv")
    calls = records("encode-214.csv")
    for frame, variant, retries in [(baseline, "band", 16), (final, "5b67273", 0)]:
        require(frame["variant"] == variant and frame["frame_id"] == "214", "第 214 帧版本错误")
        sent = [p for p in packets if p["variant"] == variant]
        require(all(p["frame"] == "214" and p["world_hash"] == frame["world_hash"] for p in sent),
                "混入其他帧的包")
        for kind, n, field in [("original", 8, "media_bytes"), ("parity", 2, "parity_bytes"),
                               ("rtx", retries, "retry_bytes")]:
            sizes = [int(p["wire_bytes"]) for p in sent if p["kind"] == kind]
            require(len(sizes) == n and sum(sizes) == int(frame[field]), f"{variant} {kind} 对账失败")
        events = [c["record"] for c in calls if c["variant"] == variant]
        require(f'at_us={frame["encoded_us"]} outcome=encoded' in events[-1], "开编时刻错误")
    for name in ("world_hash", "payload_bytes", "media_bytes", "parity_bytes", "luma_psnr_db"):
        require(baseline[name] == final[name], f"第 214 帧 {name} 不符")
    require(int(final["encoded_us"]) - int(baseline["encoded_us"]) == 66666, "开编差异不符")
    require(int(baseline["shown_us"]) - int(final["shown_us"]) == 252923, "实显差异不符")
    require((baseline["queue_dropped"], final["queue_dropped"]) == ("6", "0"), "队列丢包不符")
    print("ms-02683 种子 9 第 214 帧晚开编 66.666 ms，提前实显 252.923 ms，重传 16 → 0")


def sharp_phases(table):
    # 与 00-network-next.md 相同，首图另验。缺失或恰好 500 ms 都没有过线。
    phases = {(key, i): value for key, row in table.items()
              for i, value in enumerate(row["sharp_ms"].split(";")[1:], 1)}
    require(len(phases) == 1584, "停手阶段数不符")
    return {key for key, value in phases.items() if value != "-" and int(value) < 500}


def verify_overall(suite, final):
    early = lost(control, v1)
    recent = lost(suite, v1)
    require(not lost(v1, suite) and len(recent) == 121, "旧回放对照不符")
    require(len(early) == 69 and recent == early | final.gains, "累积收益组成不符")
    prior = lost(frozen, v1)
    require(len(prior) == 798 and final.after <= prior, "出现旧回放以外的新历史差距")
    old, current = sharp_phases(frozen), sharp_phases(suite)
    require(sharp_phases(v1) <= current == sharp_phases(control), "停手通过阶段变化")
    require(len(current) == 500 and len(old - current) == 12, "停手阶段对照不符")
    print("相对旧回放累计 121 进 0 退。停手 500 ms 内通过 500/1584 段，冻结表已过而当前未过 12 段")


def main():
    old = load(HERE.parent / "bridge/round144/results.csv")
    first = load(HERE / "first-20.csv")
    ten = load(HERE / "ten.csv")
    suite = load(HERE / "results.csv")
    require(old.keys() == suite.keys() == control.keys() and len(suite) == 144, "世界不完整")
    initial = compare(old)
    require((len(initial.gains), len(initial.losses)) == (80, 39), "上轮起点有变")
    cases = {k for k, _ in initial.losses}
    require(ten.keys() == cases and len(cases) == 10, "未覆盖原十场")
    equal(ten, {k: control[k] for k in cases})
    equal(ten, {k: suite[k] for k in cases})
    verify_decisions(cases)
    verify_packets(cases)
    verify_frame_214()
    print("原十场除执行耗时外与横带一致，发包、到达、反馈共 30 份摘要一致")
    # 第一版新增的反例单独核对，避免只恢复到横带而抹去原来的改善。
    fail = "3c1d2d5d8b664901"
    require(len(first) == 20 and first.keys() == set(list(suite)[:20]), "第一版停止点不符")
    require(len(lost(control, first)) == 3 and {k for k, _ in lost(control, first)} == {fail},
            "第一版反例不符")
    equal({fail: old[fail]}, {fail: suite[fail]})
    require(len(lost({fail: suite[fail]}, {fail: control[fail]})) == 4, "原四项改善未保留")
    print("ms-02683 种子 11 已恢复原四项改善")
    before = {k: old[k] for k in old if k not in cases}
    current = {k: suite[k] for k in before}
    equal(before, current)
    require(lost(suite, old) == initial.losses, "未逐项消除原退步")
    forfeited = {(k, m) for k, m in initial.gains if k in cases}
    require(lost(old, suite) == forfeited and len(forfeited) == 28, "撤回的改善与明细不符")
    print(f"相对上轮消除 39 项退步，同时撤回 28 项改善，其余 {len(before)} 场除耗时外一致")
    final = compare(suite)
    require(not final.losses and final.gains == initial.gains - forfeited, "横带对照不符")
    require((len(final.removed), len(final.added), len(final.after)) == (6, 0, 768), "冻结对照不符")
    verify_overall(suite, final)
    print(f"{len(suite)} 场相对横带改善 {len(final.gains)} 项，退步 {len(final.losses)} 项")
    print(f"对历史冻结表消除 {len(final.removed)} 项，新增 {len(final.added)} 项，仍退 {len(final.after)} 项")


if __name__ == "__main__":
    main()
