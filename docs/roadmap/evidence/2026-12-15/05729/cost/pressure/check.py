"""从原始表复核已结算输入的排队归属和第一个数据报差异。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

BASE, OLD, NEW = "ref310", "period60-stage", "reused64"
# 世界、第二次细化、沿用的报告、首个变化的数据报及反馈
CASES = [
    ("c8f819c64fd13797", 127, 296, 358, 299),
    ("19119cab8a11184e", 126, 285, 352, 287),
    ("4e910f6419a2a864", 129, 279, 354, 282),
    ("cad03dae2c3b3358", 129, 295, 364, 298),
]


def jobs(folder, run):
    with (folder / f"{run}-encode.csv").open(encoding="utf-8", newline="") as f:
        return {int(r["frame_id"]): r for r in csv.DictReader(f) if r["outcome"] == "encoded"}


def replay(key, second, report, packet, feedback):
    root = HERE / key
    require((root / "ref310-result.txt").read_text().strip().endswith(control[key]["fingerprint"]),
            "参考指纹变化")
    for name, seq in (("pacing", packet), ("feedback", feedback)):
        original, before, after = [read(root / f"{run}-{name}.csv.gz") for run in (BASE, OLD, NEW)]
        first = next(x for x, y in zip(original, before) if x != y)
        require(first["seq"] == str(seq), f"{key} {name} 首差变化")
        require(original == after, f"{key} {name} 时序未复原")
    reports = read(root / f"{OLD}-feedback.csv.gz")
    entry = jobs(root, OLD)
    change, first, second_step = (entry[n] for n in range(second - 2, second + 1))
    require(change["kind"] == "Change" and first["kind"] == second_step["kind"] == "Refine",
            "中间跨过参考重置")
    require(first["work"] == "Drained" and second_step["work"] == "Previous", "在途归属变化")
    require(int(change["final_bytes"]) > int(first["final_bytes"]) > int(second_step["target"]),
            "前次没有变小或本次预算足够")
    for job in (first, second_step):
        last = max((r for r in reports if r["processed_us"] != "NA"
                    and int(r["processed_us"]) <= int(job["at_us"])), key=lambda r: int(r["processed_us"]))
        require(last["seq"] == str(report) and bool(last["arrivals"]), "不是同一份带实测的反馈")
    now = jobs(root, NEW)
    require(second_step["final_qp"] == "47" and now[second]["final_qp"] == "46", "细化步数变化")
    row = load(root / f"{NEW}-result.csv")[key]
    require(all(row[k] == v for k, v in control[key].items() if k != "wall_ms"), "横带指标变化")
    print(row["name"], row["seed"], second, report, packet, feedback, row["fingerprint"])


if __name__ == "__main__":
    stop = compare(load(HERE.parent / "motion/period60-64.csv"))
    require((stop.worlds, len(stop.gains), len(stop.losses)) == (64, 71, 22), "停止点变化")
    require({k for k, _ in stop.losses} == {case[0] for case in CASES}, "反例世界变化")
    for case in CASES:
        replay(*case)
