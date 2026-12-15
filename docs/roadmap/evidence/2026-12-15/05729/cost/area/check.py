"""复核首次暂缓、校准依据、实际原片与显示。无需重放。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

KEY = "5ea7544bf8748c35"
BASE = "ref310"
OLD = "train44-stage"
NEW = "area60"


def trace(run, name):
    return read(HERE / f"{run}-{name}.csv.gz")


def jobs(run):
    with (HERE / f"{run}-encode.csv").open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def audit():
    stop = compare(load(HERE / "train44-60.csv"))
    require((stop.worlds, len(stop.gains), len(stop.losses)) == (60, 56, 9), "上轮停止点变化")
    require({k for k, field in stop.losses} == {KEY}, "反例世界变化")
    original = (HERE / "ref310-result.txt").read_text().strip()
    require(original.endswith(control[KEY]["fingerprint"]), "横带指纹不一致")
    for name, seq in [("pacing", "1228"), ("feedback", "612")]:
        before, failed, now = (trace(run, name) for run in [BASE, OLD, NEW])
        first = next(x for x, y in zip(before, failed) if x != y)
        require(first["seq"] == seq, f"{name} 首差变化")
        require(before == now, f"{name} 未还原")
    old = [r for r in jobs(OLD) if r["outcome"] == "defer_refine" and r["frame_id"] == "253"]
    require(len(old) == 24 and old[0]["at_us"] == "20699793", "暂缓次数或时刻不符")
    require({r["work"] for r in old} == {"Drained"}, "出现未结参考")
    completed = {int(r["frame_id"]): r for r in jobs(NEW) if r["outcome"] == "encoded"}
    before, current = completed[222], completed[253]
    edits = [completed[i] for i in range(223, 253)]
    require(all(e["kind"] == "Change" for e in edits), "中间存在重置")
    total = sum(int(e["final_bytes"]) for e in edits)
    loss = sum(max(int(e["area_points"]), int(e["area_detail"])) for e in edits)
    require((total, loss) == (10679, 0), "累计变化不符")
    require(before["final_qp"] == current["step_top"] == "24", "不相邻的单步")
    center = (int(before["final_bytes"]) + int(current["step_accepted_bytes"])) // 2
    require(center == int(current["center_bytes"]) == 15640, "校准后的估值不符")
    require(current["at_us"] == old[0]["at_us"] and current["final_bytes"] == "17677", "提交变化")
    packets = [p for p in trace(NEW, "pacing") if p["frame"] == "253" and p["kind"] != "rtx"]
    wire = sum(int(p["wire_bytes"]) for p in packets)
    require(wire == 21795 and int(current["estimated_wire"]) < wire <= int(current["available_wire"])
            < int(old[0]["estimated_wire"]), "分片、校验或可用预算不符")
    frame = next(r for r in trace(NEW, "frames") if r["frame_id"] == "253")
    require(frame["shown_us"] == "20872994", "未按原时序显示")
    row = load(HERE / f"{NEW}-result.csv")[KEY]
    require(all(row[k] == v for k, v in control[KEY].items() if k != "wall_ms"), "横带指标变化")
    print("ms-02703 种子 4 第 253 帧，首发含保护", wire, "B，指纹", row["fingerprint"])


if __name__ == "__main__":
    audit()
