"""仅用已归档数据复算跨输入估计、完整交网开销和两处首差。"""
import csv
import sys
from pathlib import Path
from statistics import mean, median

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

BASE, OLD, NEW = "ref310", "copies68-stage", "anchor72"
TWO, THREE = "b26e553de99f4ba9", "669049a146e19a31"


def rows(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def audit_estimates():
    errors = []
    for r in rows(HERE / "incoming.csv"):
        x, y, z, raw, actual = (int(r[k]) for k in ("third", "second", "last", "raw", "actual"))
        prior = (raw + z) // 2
        typical = (raw + median((x, y, z))) // 2
        require((prior, typical) == (int(r["prior"]), int(r["median"])), "单步报价变化")
        if not actual:
            require((r["name"], r["seed"], r["frame"]) == ("ms-02626", "2", "207"), "未提交样本")
            continue
        errors.append((prior - actual, typical - actual))
    require(len(errors) == 32, "已提交样本数变化")
    for series in zip(*errors):
        print("跨输入样本", len(series), "平均绝对误差 B", round(mean(map(abs, series)), 2),
              "低估", sum(d < 0 for d in series))
    changes = []
    for r in rows(HERE / "cost.csv"):
        affordable = int(r["first_wire"]) - int(r["input_wire"]) <= int(r["target"])
        if affordable != (int(r["first_bytes"]) < int(r["input_bytes"])):
            changes.append((r["name"], r["seed"], r["second"]))
    require(changes == [("ms-02626", "3", "127")], "旧反馈下的增量筛选变化")


def verify(key, packet, report):
    root = HERE / key
    require((root / "ref310-result.txt").read_text().strip().endswith(control[key]["fingerprint"]),
            "横带指纹不符")
    for name, seq in [("pacing", packet), ("feedback", report)]:
        original, before, after = [read(root / f"{run}-{name}.csv.gz") for run in (BASE, OLD, NEW)]
        first = next(x for x, y in zip(original, before) if x != y)
        require(first["seq"] == str(seq), f"{name} 首差变化")
        require(original == after, f"{name} 未复原")
    before = rows(root / f"{OLD}-encode.csv")
    jobs = {int(r["frame_id"]): r for r in rows(root / f"{NEW}-encode.csv") if r["outcome"] == "encoded"}
    if key == TWO:
        held = [r for r in before if r["outcome"] == "defer_refine"]
        require(len(held) == 24 and held[0]["frame_id"] == "207", "暂缓记录变化")
        require((held[0]["center_bytes"], held[0]["estimated_wire"]) == ("6668", "8066"), "旧费用变化")
        require([int(jobs[i]["final_bytes"]) for i in (174, 175, 176)] == [4566, 4462, 6277],
                "历史步骤变化")
        current = jobs[207]
        require((current["at_us"], current["center_bytes"], current["estimated_wire"],
                 current["available_wire"], current["final_bytes"]) ==
                ("20699793", "5813", "7211", "7232", "3906"), "新报价或实际提交变化")
    else:
        interim = read(root / "window72-pacing.csv.gz")
        original = read(root / f"{BASE}-pacing.csv.gz")
        first = next(x for x, y in zip(original, interim) if x != y)
        require(first["seq"] == "355", "中间版本的交网差异变化")
        interim_reports = read(root / "window72-feedback.csv.gz")
        at = int(jobs[128]["at_us"])
        last = max((r for r in interim_reports if r["processed_us"] != "NA" and int(r["processed_us"]) < at),
                   key=lambda r: int(r["processed_us"]))
        parity = next(r for r in interim if r["seq"] == "351")
        require(last["seq"] == "285" and last["arrivals"].startswith("351:") and
                (parity["kind"], parity["frame"]) == ("parity", "126"), "第 128 帧的反馈归属不符")
        frames = {int(r["frame_id"]): r for r in read(root / f"{NEW}-frames.csv.gz")}
        wire = [int(frames[i]["media_bytes"]) + int(frames[i]["parity_bytes"]) for i in (125, 126)]
        require(wire == [2194, 2450] and wire[1] - wire[0] <= int(jobs[127]["target"]), "增量不符")
        require((jobs[127]["final_qp"], jobs[128]["final_qp"]) == ("46", "44"), "细化没有恢复")
        third = int(frames[127]["media_bytes"]) + int(frames[127]["parity_bytes"])
        require(third == 2508 and third - wire[0] <= int(jobs[128]["target"]), "累计增量不符")
    row = load(root / f"{NEW}-result.csv")[key]
    require(all(row[k] == v for k, v in control[key].items() if k != "wall_ms"), "横带指标变化")
    print(row["name"], row["seed"], packet, report, row["fingerprint"])


if __name__ == "__main__":
    stop = compare(load(HERE / "copies68-72.csv"))
    require((stop.worlds, len(stop.gains), len(stop.losses)) == (72, 63, 7), "停止点变化")
    require({k for k, _ in stop.losses} == {TWO, THREE}, "反例世界变化")
    audit_estimates()
    verify(TWO, 623, 521)
    verify(THREE, 352, 284)
