"""验证同源输入的发包布局以及反馈跨拍。读取归档，不跑仿真。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

KEY = "9939473b5a67e412"
OLD = "ref310"
TRIAL = "origin10-stage"
NEW = "input28"


def trace(run, name):
    return read(HERE / f"{run}-{name}.csv.gz")


def audit():
    prior = (HERE / "ref310-result.txt").read_text().strip()
    require(prior.endswith(control[KEY]["fingerprint"]), "旧横带未复现")
    stop = compare(load(HERE / "origin10-28.csv"))
    require(stop.worlds == 28 and len(stop.gains) == 57 and len(stop.losses) == 3,
            "上轮停止记录有变化")
    for kind, seq in (("pacing", 1059), ("feedback", 508)):
        before, changed, fixed = [trace(arm, kind) for arm in (OLD, TRIAL, NEW)]
        x, y = next((x, y) for x, y in zip(before, changed) if x != y)
        require(x["seq"] == y["seq"] == str(seq), "首个差异提前")
        require(before == fixed, "未还原发包与反馈时序")
    for run, sizes in [(OLD, [1194, 69, 1200]), (TRIAL, [632, 631, 638]), (NEW, [1194, 69, 1200])]:
        packets = [int(r["wire_bytes"]) for r in trace(run, "pacing") if r["frame"] == "155"]
        require(packets == sizes, "列宽变化")
        frame = next(r for r in trace(run, "frames") if r["frame_id"] == "155")
        require(frame["shown_us"] == "18002073", "实显时刻变化")
        arrival = next(r for r in trace(run, "arrivals") if r["seq"] == "1059")
        require((int(arrival["arrived_us"]) < 18_000_000) == (run == TRIAL), "未跨回报边界")
        opportunity = next(r for r in trace(run, "opportunities") if r["at_us"] == "17966487")
        require(opportunity["pending_change"] == "true", "未携带输入")
        with (HERE / f"{run}-encode.csv").open(encoding="utf-8", newline="") as f:
            job = next(r for r in csv.DictReader(f) if r["frame_id"] == "155")
        require(job["kind"] == "Change" and job["final_bytes"] == "1193", "开编决策变化")
    record = load(HERE / "input28-result.csv")[KEY]
    require(all(record[k] == v for k, v in control[KEY].items() if k != "wall_ms"),
            "与原横带指标不一致")
    print("ms-02651 种子 7 第 155 帧，发包 1059 和反馈 508 恢复，指纹", record["fingerprint"])


if __name__ == "__main__":
    audit()
