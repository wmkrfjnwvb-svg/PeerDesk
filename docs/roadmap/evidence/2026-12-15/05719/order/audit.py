"""核对原门槛及 2×2 对照。默认只读归档，可另传本地重跑的默认、横带两张 144 场表。"""

import csv
import runpy
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
OLD = HERE.parents[2] / "2026-12-14/05719/feedback-chain"
suite = runpy.run_path(str(OLD / "suite.py"))
require, load, lost, equal, value = (
    suite[k] for k in ("require", "load", "lost", "equal", "metric_value")
)
v1, frozen = (suite["band"][k] for k in ("v1", "frozen"))
control = load(OLD / "band/trial-144.csv")


def read(name):
    with (HERE / name).open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def check_line(rows, expected):
    line = {k: r for k, r in control.items() if r["name"] == "ms-05719"}
    require(
        rows.keys() == line.keys() and len(rows) == 12, "线路必须包含相同的 12 个世界"
    )
    actual = (
        len(lost(line, rows)),
        len(lost(rows, line)),
        len(lost(v1, rows)),
        len(lost(frozen, rows)),
    )
    require(actual == expected, f"门槛结果不符 {actual}")
    print("对上轮退/进、对 v1 退、对冻结退", *actual)


def check_cross(front, rs, front_cross, rs_cross):
    affected = {k for k in front if front[k]["fingerprint"] != rs[k]["fingerprint"]}
    require(
        front_cross.keys() == rs_cross.keys() == affected and len(affected) == 6,
        "受影响世界错误",
    )
    for r in read("draws.csv"):
        require(
            int(r["at_us"]) == 12499875
            and int(r["old"]) == 2 * int(r["sent"]) - int(r["lost"]),
            "抽签数不符",
        )
    edge = {(r["order"], r["seed"]): (r["old"], r["new"]) for r in read("draws.csv")}
    require(len(edge) == 12, "抽签对照不全")
    for k in affected:
        seed = front[k]["seed"]
        a, b = edge["front", seed]
        require(edge["rs", seed] == (b, a), "没有双向交换")
        if a == b:
            equal({k: front[k]}, {k: front_cross[k]})
            equal({k: rs[k]}, {k: rs_cross[k]})
    rng = lost(front, front_cross)
    state = lost(front, rs_cross)
    for key in sorted(lost(front, rs), key=lambda x: (int(front[x[0]]["seed"]), x[1])):
        k, metric = key
        yield {
            "seed": front[k]["seed"],
            "world_hash": k,
            "metric": metric,
            "front": value(front[k], metric),
            "front_cross": value(front_cross[k], metric),
            "rs_cross": value(rs_cross[k], metric),
            "rs": value(rs[k], metric),
            "worse_front_cross": int(key in rng),
            "worse_rs_cross": int(key in state),
        }


def check_idle():
    result = Counter()
    for k, r in control.items():

        def flags(row):
            return [
                s != "-" and 0 <= float(s) < 500 for s in row["sharp_ms"].split(";")[1:]
            ]

        result.update(zip(flags(frozen[k]), flags(r), strict=True))
    require(
        result
        == {
            (True, True): 466,
            (True, False): 12,
            (False, True): 34,
            (False, False): 1072,
        },
        "非首段静止分布变化",
    )
    print("冻结与本轮静止段均达标、失守、新达标、均未达标", 466, 12, 34, 1072)


def interventions(front, rs):
    (key,) = [k for k, r in front.items() if r["seed"] == "8"]
    front_swap, rs_swap = (load(HERE / f"swap-{name}.csv") for name in ("front", "rs"))
    require(front_swap.keys() == rs_swap.keys() == {key}, "干预对照缺失")
    for trial in (front_swap, rs_swap):
        require(len(lost(front, trial)) == 6, "换排队输入后的全程指标已变")
    require(
        lost(front, rs_swap) == lost(front, {key: rs[key]}), "恢复单帧未保持原反例集合"
    )
    cases = read("misses.csv")
    require(
        len(cases) == 5
        and all(
            r["packets"] == "3"
            and r["send_us"] == "0"
            and r["verdict"] == "AtLeast"
            and int(r["truth_us"]) > 0
            for r in cases
        ),
        "漏判来源已变",
    )
    for row in read("service.csv"):
        if row["model"] == "anchored":
            require(
                sum(r["order"] == row["order"] for r in cases)
                == int(row["false_empty"]),
                "漏判数量与反例清单不符",
            )


def main():
    front, rs, data, fc, rc = (
        load(HERE / (f + ".csv"))
        for f in ("front", "rs", "data", "front-cross", "rs-cross")
    )
    equal(load(OLD / "band/trial.csv"), front)
    check_line(front, (0, 0, 0, 134))
    check_line(data, (44, 57, 41, 127))
    check_line(rs, (43, 62, 43, 121))
    rows = list(check_cross(front, rs, fc, rc))
    count = Counter((r["worse_front_cross"], r["worse_rs_cross"]) for r in rows)
    require(count == {(1, 1): 17, (0, 0): 5, (1, 0): 4, (0, 1): 17}, str(count))
    check_idle()
    interventions(front, rs)
    if sys.argv[1:] == ["--write"]:
        with (HERE / "losses.csv").open("x", encoding="utf-8", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
        return
    require(
        read("losses.csv") == [{k: str(v) for k, v in row.items()} for row in rows],
        "反例不一致",
    )
    if len(sys.argv) == 3:
        equal(load(OLD / "default-144.csv"), load(sys.argv[1]))
        equal(control, load(sys.argv[2]))
        print("两套 144 场全部列一致，已排除 wall_ms")
    else:
        require(len(sys.argv) == 1, "输入默认和横带两张本地表")


if __name__ == "__main__":
    main()
