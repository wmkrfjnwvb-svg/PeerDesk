"""检查第 14 帧开编时可见的反馈与补发。保留后续错误暂缓作反例。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

BASE, OLD, NEW = "ref310", "anchor72-stage", "bridge80"
KEY = "79f53f4a336d3b70"


def trace(run, name):
    return read(HERE / f"{run}-{name}.csv.gz")


def jobs(run):
    with (HERE / f"{run}-encode.csv").open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def audit():
    stop = compare(load(HERE / "anchor72-80.csv"))
    require((stop.worlds, len(stop.gains), len(stop.losses)) == (80, 60, 8), "停止点变化")
    require({k for k, _ in stop.losses} == {KEY}, "反例世界变化")
    ref = (HERE / "ref310-result.txt").read_text().strip()
    require(ref.endswith(control[KEY]["fingerprint"]), "横带指纹不符")
    for name, seq in (("pacing", 57), ("feedback", 48)):
        base, before, after = [trace(run, name) for run in (BASE, OLD, NEW)]
        first = next(x for x, y in zip(base, before) if x != y)
        require(first["seq"] == str(seq), f"{name} 首差变化")
        require(base == after, f"{name} 没有复原")
    packets = {int(p["seq"]): p for p in trace(OLD, "pacing")}
    reports = {int(f["seq"]): f for f in trace(OLD, "feedback")}
    prev, now = [{int(r["frame_id"]): r for r in jobs(run) if r["outcome"] == "encoded"}
                 for run in (OLD, NEW)]
    start = int(prev[13]["at_us"])
    at = int(prev[14]["at_us"])
    require(start == 1066656 and at == 1166655, "两次开编时刻变化")
    require(int(reports[44]["processed_us"]) < at < int(reports[45]["processed_us"]), "反馈边界变化")
    require(reports[44]["arrivals"].startswith("51:") and packets[51]["kind"] == "parity"
            and int(packets[51]["at_us"]) < start, "第 44 份反馈未单独报告旧校验")
    require(sum(int(packets[q]["wire_bytes"]) for q in (55, 56)) == 1278, "重发费用变化")
    for q in (55, 56):
        r = packets[q]
        require(r["frame"] == "12" and r["kind"] == "rtx" and start < int(r["at_us"]) < at,
                "补发与新输入时间不符")
        require(all(all(v.split(":")[0] != str(q) for v in f["arrivals"].split("|"))
                    for n, f in reports.items() if n <= 44), "补发已有报告")
    require((prev[14]["target"], now[14]["target"]) == ("457", "457"), "预算改变")
    require((prev[14]["final_qp"], now[14]["final_qp"]) == ("39", "46"), "QP 选择不符")
    blocked = [r for r in jobs(OLD) if r["outcome"] == "defer_refine"]
    require(len(blocked) == 24 and blocked[0]["frame_id"] == "200", "后续暂缓变化")
    require(now[200]["kind"] == "Change", "第 200 帧的输入归属未恢复")
    row = load(HERE / f"{NEW}-result.csv")[KEY]
    require(all(row[k] == v for k, v in control[KEY].items() if k != "wall_ms"), "横带指标变化")
    print("ms-09217 种子 11，修复第 14 帧旧校验与新补发的归属", row["fingerprint"])


if __name__ == "__main__":
    audit()
