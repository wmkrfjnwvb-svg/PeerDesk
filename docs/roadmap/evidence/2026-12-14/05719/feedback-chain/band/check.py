"""对比保留运动证明的新旧路径。使用原严格门槛，画质之外的列也逐项核对。"""

import csv
import gzip
import runpy
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
checks = runpy.run_path(str(HERE.parent / "verify.py"))
load = checks["load"]
require = checks["require"]
lost = checks["lost"]
equivalent = checks["equivalent"]
base = load(HERE.parent.parent / "seed-audit/runs/envelope-144.csv")
line = {k: v for k, v in base.items() if v["name"] == "ms-05719"}
v1 = load("crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv")
frozen = load("crates/e2e/bench/ms144/baseline.csv")


def display(path):
    stream = gzip.open if path.suffix == ".gz" else open
    with stream(path, "rt", encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def audit(before, candidate):
    require(before.keys() == candidate.keys(), "世界不匹配")
    allowed = {
        "shown_psnr_p10_mean",
        "shown_psnr_p10_min",
        "blurry_ms",
        "sharp_ms",
        "wall_ms",
    }
    changed_worlds = set()
    changes = []
    proof = display(HERE / "changed.csv") if len(candidate) == 144 else []
    for item in proof:
        require(
            len(item["non_quality_sha256"]) == 64
            and 0 < int(item["improved"]) <= int(item["shown"]),
            "轨迹复核缺失",
        )
    for k, row in before.items():
        new = candidate[k]
        require(row.keys() == new.keys(), "列集合不符")
        for field in row:
            if row[field] != new[field]:
                if field != "wall_ms":
                    changed_worlds.add(row["world_hash"])
                if field == "fingerprint":
                    evidence = [
                        item
                        for item in proof
                        if item["world_hash"] == row["world_hash"]
                    ]
                    require(len(evidence) == 1, "指纹变化需要逐项复核")
                    event = evidence[0]
                    require(
                        event["old"] == row[field]
                        and event["new"] == new[field]
                        and event["phase_end"],
                        "阶段画质与指纹没有对应证据",
                    )
                    print(
                        row["name"],
                        row["seed"],
                        "已核对阶段末画质及指纹",
                        event["phase_end"],
                    )
                    continue
                require(field in allowed, f"{k} {field} 出现非画质变化")
                if field != "wall_ms":
                    changes.append(
                        (row["name"], row["seed"], field, row[field], new[field])
                    )
    if len(candidate) == 144:
        require(
            len(changed_worlds) == len(proof)
            and changed_worlds == {e["world_hash"] for e in proof},
            "逐事件证据与有变化的世界不一致",
        )
    print(len(candidate), "场，画质变化", len(changes))
    for entry in changes:
        print(*entry)
    for label, ref in (("同版本原格式", before), ("v1", v1), ("冻结", frozen)):
        selected = {k: ref[k] for k in before}
        bad = lost(selected, candidate)
        good = lost(candidate, selected)
        print(label, "退步", len(bad), "改善", len(good))
        if label != "冻结":
            require(not bad, f"{label} 新退步 {bad}")
        else:
            original = lost(selected, before)
            require(not (bad - original), "冻结有新增失败")
            print("消除冻结差距", len(original - bad))


def check_rank():
    rows = display(HERE / "rank.csv.gz")
    require(
        len({(r["seed"], r["seq"]) for r in rows}) == len(rows) == 5571, "重传清单不符"
    )
    require(len({(r["seed"], r["frame"]) for r in rows}) == 798, "样本帧数不符")
    for r in rows:
        require(
            int(r["generated_us"]) < int(r["shown_us"])
            and int(r["generated_us"])
            <= int(r["approved_us"])
            <= int(r["sent_us"])
            < int(r["settled_us"]),
            "重传时间线不符",
        )
        require(
            r["known"] == "0" and int(r["rank_us"]) <= int(r["shown_us"]),
            "原片确认或 RS 证据矛盾",
        )
    for stage, count in [("approved_us", 3899), ("sent_us", 4097)]:
        require(
            sum(int(r[stage]) > int(r["shown_us"]) for r in rows) == count,
            "实显后事件数不符",
        )
    for label, count in [
        ("first", 78),
        ("lost", 480),
        ("duplicate", 81),
        ("late", 4932),
    ]:
        require(sum(r["outcome"] == label for r in rows) == count, "重传分组不符")
    require(
        sum(r["right_evidence"] == "0" and r["outcome"] == "first" for r in rows) == 25,
        "无右侧证据首达数不符",
    )
    switching = [r for r in rows if r["seed"] == "8" and r["frame"] == "192"]
    require(
        len(switching) == 61
        and {(r["report"], r["fragment"]) for r in switching if r["outcome"] == "first"}
        == {("244", "3"), ("244", "4"), ("245", "31"), ("245", "33")},
        "切窗反例不符",
    )
    print("已核对 5,571 个实际重传，78 个在 RS 凑齐前或凑齐时首达")


def main():
    check_rank()
    raw = display(HERE / "whole-shown.csv.gz")
    require(
        len(raw) == 512 and all(r["before_db"] == r["after_db"] for r in raw),
        "全遮挡实验不符",
    )
    frames = display(HERE / "strip-shown.csv.gz")
    require(
        len({(r["seed"], r["frame"]) for r in frames}) == len(frames) == 6143,
        "实显重复或遗漏",
    )
    deltas = [float(r["after_db"]) - float(r["before_db"]) for r in frames]
    require(min(deltas) >= 0 and sum(v > 0 for v in deltas) == 157, "逐帧结果不符")
    print(
        "实显",
        len(frames),
        "改善",
        sum(v > 0 for v in deltas),
        "退步",
        sum(v < 0 for v in deltas),
    )
    sample = load(HERE / "prototype.csv")
    equivalent(line, load(HERE / "control.csv"))
    equivalent(sample, load(HERE / "trial.csv"))
    audit(line, sample)
    for item in sys.argv[1:]:
        path = Path(item)
        if path.name.endswith(("shown.csv", "shown.csv.gz")):
            require(display(path) == frames, "正式格式实显有变化")
            continue
        results = load(path)
        if len(results) == 144:
            audit(base, results)
            results = {k: results[k] for k in line}
        equivalent(sample, results)
        print(path.name, "十二种子与原型相符")


if __name__ == "__main__":
    main()
