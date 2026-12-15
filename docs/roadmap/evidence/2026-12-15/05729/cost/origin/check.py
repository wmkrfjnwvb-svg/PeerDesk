"""复用两条线路的原始记录，比对催片和测量归属。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

KEY = "e4cc2615d027d3f9"


def rows(arm, table):
    file = HERE / f"{arm}-{table}.csv"
    if table == "encode":
        with file.open(encoding="utf-8", newline="") as f:
            return list(csv.DictReader(f))
    return read(file.with_suffix(".csv.gz"))


def source(arm, report, progress, measured):
    feedback = next(r for r in rows(arm, "feedback") if r["seq"] == str(report))
    packets = {r["seq"]: r for r in rows(arm, "pacing")}
    frames = set()
    for part in feedback["arrivals"].split("|"):
        seq, at = part.split(":")
        packet = packets[seq]
        require(packet["kind"] == "original" and at != "NA", "不是实收原片")
        frames.add(int(packet["frame"]))
    require(progress in feedback["progress"].split("|") and frames == {measured},
            "排队回报归属有变化")
    print("反馈", report, "列出进度", progress, "实际测量原片属于", measured)


def audit():
    results = load(HERE / "origin10-24.csv")
    baseline = load(HERE.parent / "billing/repeat-24.csv")
    require(results.keys() == baseline.keys(), "前 24 场世界有变化")
    current = compare(results)
    require((len(current.gains), len(current.losses), len(current.before), len(current.after),
             len(current.added)) == (52, 0, 117, 111, 0), "前 24 场逐项结论变化")
    for name in ("origin10-guards", "origin10-target", "origin10-result"):
        for key, record in load(HERE / f"{name}.csv").items():
            require(record == results[key], "隔离复用的记录有差异")
    stopped = compare(load(HERE / "trim24-line.csv"))
    require(stopped.worlds == 10 and len(stopped.losses) == 16 and len(stopped.added) == 12,
            "同线停止记录有变化")
    source("trim24", 341, "120:3", 121)
    source("../chain/trim24-6fa7", 767, "321:1", 321)
    for table, seq in (("feedback", "344"), ("pacing", "717")):
        old, trial, new = (rows(arm, table) for arm in ("repeat", "trim24", "origin10"))
        a, b = next((a, b) for a, b in zip(old, trial) if a != b)
        require(a["seq"] == b["seq"] == seq and old == new, "首次差异或恢复时序有变化")
    for arm, qp, size in (("trim24", "41", "4199"), ("origin10", "39", "11959")):
        step = next(r for r in rows(arm, "encode") if r["frame_id"] == "122")
        require((step["final_qp"], step["final_bytes"]) == (qp, size), "QP 决策变化")
    require(rows("repeat", "frames") == rows("origin10", "frames"), "实显记录不同")
    for arm in ("repeat", "origin10"):
        result = load(HERE / f"{arm}-result.csv")[KEY]
        require(all(result[k] == v for k, v in control[KEY].items() if k != "wall_ms"),
                "与横带不一致")
    print("ms-05729 种子 3 恢复横带指纹", control[KEY]["fingerprint"])


if __name__ == "__main__":
    audit()
