"""独立核对原有基准和到期因果对照。只在仓库根目录读取仿真结果。"""

import csv
import runpy
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
PAIRED = runpy.run_path("scripts/paired-compare.py")
load = PAIRED["load_strict"]


def rows(name):
    with (HERE / name).open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def require(condition, why):
    if not condition:
        raise ValueError(why)


def subset(reference, trial):
    return {key: reference[key] for key in trial}


def equivalent(reference, trial):
    require(reference.keys() == trial.keys(), "世界集合不同")
    for k, row in trial.items():
        require(row.keys() == reference[k].keys(), "列集合不同")
        for field in row:
            if field != "wall_ms":
                require(row[field] == reference[k][field], f"{k} {field} 不等价")


def lost(reference, trial):
    # 同一个种子在不同网络世界中反复出现。用严格比较器的世界键保留身份。
    failures = {
        (key, report.split(" seed=", 1)[1].split()[1])
        for key, row in trial.items()
        for report in PAIRED["regressions"]({key: reference[key]}, {key: row})
    }
    require(
        len(failures)
        == sum(1 for _ in PAIRED["regressions"](subset(reference, trial), trial)),
        "退步项合并或遗漏",
    )
    return failures


def check_events():
    episodes = rows("link.csv")
    ids = [
        (item["seed"], frame)
        for item in episodes
        for frame in item["timeout"].split("|")
    ]
    archived = rows("../seed-audit/timeouts.csv")
    require(
        Counter(ids) == Counter((r["seed"], r["frame_id"]) for r in archived),
        "超时清单不符",
    )
    require(
        len({(e["seed"], e["recovery_key"]) for e in episodes}) == len(episodes) == 8,
        "恢复计费重复或遗漏",
    )
    require(
        all(e["source_pending"] == "false" for e in episodes),
        "恢复前已有未处理的新输入",
    )
    require(
        all(
            int(e["expired_us"]) < int(e["generated_us"]) < int(e["processed_us"])
            for e in episodes
        ),
        "控制报时序不符",
    )
    for field in [
        "shown_before",
        "original_B",
        "fec_B",
        "retry_B",
        "before_receipt_B",
        "same_prefix",
    ]:
        print(field, sum(int(item[field]) for item in episodes))
    impact = rows("impact.csv")
    require(
        Counter(r["seed"] for r in impact) == Counter({r["seed"] for r in episodes}),
        "影响清单不符",
    )
    for r in impact:
        for total, pieces in [
            ("published", ["input_frames", "idle_frames"]),
            ("shown", ["shown_input", "shown_idle"]),
            ("same_start", ["slower", "faster", "unchanged"]),
        ]:
            require(
                int(r[total]) == sum(int(r[p]) for p in pieces),
                f"{r['seed']} {total} 对账失败",
            )
    for col in [
        "published",
        "input_frames",
        "idle_frames",
        "shown_input",
        "shown_idle",
        "sent_delta_B",
    ]:
        print(col, sum(int(r[col]) for r in impact))


def main():
    frozen = load("crates/e2e/bench/ms144/baseline.csv")
    v1 = load("crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv")
    base = load(HERE.parent / "seed-audit/runs/envelope-144.csv")
    line = {k: r for k, r in base.items() if r["name"] == "ms-05719"}
    require(len(line) == 12 and len(base) == 144, "场次不符")
    for name in ("original", "ingress", "ledger", "current"):
        equivalent(line, load(HERE / (name + ".csv")))
    print("四组十二场逐列一致")
    check_events()
    silent = load(HERE / "silent.csv")
    require(line.keys() == silent.keys(), "负对照世界集合不符")
    bad = lost(v1, silent)
    require(len(bad) == 46, "负对照差距不符")
    print("silent v1/frozen", len(bad), len(lost(frozen, silent)))
    print(Counter(field.split("[")[0] for _, field in bad))
    matched = load(HERE / "matched.csv")
    require(matched.keys() == silent.keys(), "抽样对照缺场")
    exchange = rows("exchange.csv")
    changed = {
        r["seed"]
        for r in silent.values()
        if r["fingerprint"] != line[r["world_hash"]]["fingerprint"]
    }
    require(
        Counter(e["seed"] for e in exchange) == Counter(changed), "切点与变更场次不一致"
    )
    for r in exchange:
        require(
            int(r["control_in_flight"]) == 0
            and int(r["previous"]) == 2 * int(r["packets"]) - int(r["losses"]),
            "抽样切换位置不符合逐包计数",
        )
    shifted = lost(v1, matched)
    require(
        (len(bad & shifted), len(bad - shifted), len(shifted - bad)) == (32, 14, 8),
        "交叉项对照不一致",
    )
    print("matched v1/frozen", len(shifted), len(lost(frozen, matched)))
    for label, group in [
        ("both", bad & shifted),
        ("only initial", bad - shifted),
        ("new", shifted - bad),
    ]:
        print(label, len(group), Counter(field.split("[")[0] for _, field in group))
    resumed = rows("resume.csv")
    require(
        Counter((r["seed"], r["run"]) for r in resumed)
        == Counter((seed, run) for seed in changed for run in ("ledger", "silent")),
        "首次变化记录不全",
    )
    for r in resumed:
        require(r["captured_us"] == r["boundary_us"], "首个源变化没有立即捕获")
    if len(sys.argv) > 2:
        for label in ("ledger", "silent", "matched"):
            name = label + ".csv"
            equivalent(load(HERE / name), load(Path(sys.argv[2]) / name))
        print("三个诊断对照已重现")
    if len(sys.argv) > 1:
        sample = load(sys.argv[1])
        equivalent(base if len(sample) == 144 else line, sample)
        print("新结果等价，v1/frozen", len(lost(v1, sample)), len(lost(frozen, sample)))


if __name__ == "__main__":
    main()
