"""核对两次空路径等待及中间变化的已提交费用。"""
import csv
import sys
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require


def records(path):
    with path.open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def audit_sample(sample):
    key = sample["world"]
    folder = HERE / control[key]["seed"]
    previous, frame = (int(sample[f]) for f in ("previous", "frame"))
    original = (folder / "ref310-result.txt").read_text(encoding="utf-8").strip()
    require(original.endswith(control[key]["fingerprint"]), "原始指纹不符")
    jobs = records(folder / "input28-stage-encode.csv")
    done = [j for j in jobs if j["outcome"] == "encoded"]
    last = next(j for j in done if int(j["frame_id"]) == previous)
    changes = [j for j in done if previous < int(j["frame_id"]) < frame]
    require(len(changes) == frame - previous - 1 and all(j["kind"] == "Change" for j in changes),
            "有重置或缺少样本")
    cost = sum(int(j["final_bytes"]) for j in changes)
    require(cost == int(sample["intervening_bytes"]) < int(last["final_bytes"]),
            "中间变化费用不符")
    waits = [j for j in jobs if int(j["frame_id"]) == frame and j["outcome"] == "defer_refine"]
    first = waits[0]
    require(first["step_top"] == last["final_qp"] and first["work"] == "Drained", "上次单步不适用")
    current = records(folder / "still36-encode.csv")
    now = next(j for j in current if j["at_us"] == first["at_us"])
    require(now["outcome"] == "encoded" and now["center_bytes"] == sample["middle"],
            "未采用已提交单步的估计")
    require(int(first["estimated_wire"]) > int(now["available_wire"]) >= int(now["estimated_wire"]),
            "报价与可用费用关系有变")
    result = load(folder / "still36-result.csv")[key]
    require(all(result[k] == v for k, v in control[key].items() if k != "wall_ms"), "横带指标变化")
    for table in ("pacing", "feedback"):
        a, b = [read(folder / f"{arm}-{table}.csv.gz") for arm in ("ref310", "still36")]
        require(a == b, "发包或回报时序有变")
    print("种子", control[key]["seed"], "帧", frame, "原等待", len(waits), "次，开编前估计",
          now["center_bytes"], "B，实际", now["final_bytes"], "B")


def audit():
    rows = records(HERE / "intervening.csv")
    for row in rows:
        require((int(row["raw"]) + int(row["previous_bytes"])) // 2 == int(row["middle"]),
                "中心值不符")
    completed = [row for row in rows if row["outcome"] == "encoded"]
    require(len(completed) == 15 and len(rows) == 17, "样本集变化")
    for field in ("raw", "middle"):
        errors = [int(row[field]) - int(row["actual"]) for row in completed]
        print(field, "15 次平均绝对误差", round(mean(map(abs, errors))), "B，低估", sum(e < 0 for e in errors), "次")
    stop = compare(load(HERE.parent / "input/input28-36.csv"))
    require((len(stop.gains), len(stop.losses), len(stop.added)) == (65, 9, 3), "停止条件变化")
    for row in rows:
        if row["outcome"] == "defer_refine":
            audit_sample(row)


if __name__ == "__main__":
    audit()
