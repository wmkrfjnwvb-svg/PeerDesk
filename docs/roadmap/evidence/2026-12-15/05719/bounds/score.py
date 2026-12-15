"""复用原计分器。按相同世界配对比较，逐列复验忽略 wall_ms。"""

import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "order"))
from audit import control, equal, frozen, load, lost, require, v1

line = {k: v for k, v in control.items() if v["name"] == "ms-05719"}
exchange = load(HERE.parent / "receipts/exchange.csv")


def score(name, reference, candidate):
    require(candidate.keys() == reference.keys(), "世界集合不同")
    pair = (len(lost(reference, candidate)), len(lost(candidate, reference)))
    gates = (len(lost(v1, candidate)), len(lost(frozen, candidate)))
    print(name, "相对同配置退/进、对 v1 退、对冻结退", *pair, *gates)
    return pair + gates


def main():
    result = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE
    if result != HERE:
        equal(exchange, load(result / "current.csv"))
    require(len(line) == len(exchange) == 12, "单线归档不全")
    for name, reference, expected in [
        ("plain", line, (104, 121, 101, 115)),
        ("generation", line, (5, 13, 5, 129)),
        ("wake", line, (7, 10, 7, 135)),
        ("cadence", line, (7, 16, 6, 126)),
        ("recheck", exchange, (82, 112, 89, 97)),
    ]:
        candidate = load(result / f"{name}.csv")
        equal(load(HERE / f"{name}.csv"), candidate)
        require(score(name, reference, candidate) == expected, "原指标有变化")

    full = load(result / "cadence-144.csv")
    require(len(full) == 144 and full.keys() == control.keys(), "144 场世界不同")
    equal(load(HERE / "cadence-144.csv"), full)
    equal(load(HERE / "cadence.csv"), {k: full[k] for k in line})
    require(score("cadence-144", control, full) == (76, 83, 73, 813), "全套指标有变化")


if __name__ == "__main__":
    main()
