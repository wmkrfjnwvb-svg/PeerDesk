"""按原验收器核对各组结果。每次只配对同一世界、同一输入。"""

import sys
from collections import Counter
from pathlib import Path

from results import HERE, control, frozen, load, lost, read, require, save, v1

NAMES = ("base", "coded", "bytes", "both", "question", "evidence", "continuity")


def verify(path, expected):
    rows = load(path)
    require(rows.keys() == expected.keys(), "缺少世界")
    for key, row in rows.items():
        require(row.keys() == expected[key].keys(), "字段变化")
        for name, value in row.items():
            if name != "wall_ms":
                require(value == expected[key][name], f"{path} {key} {name} 与归档不同")
    return rows


def matrix(data):
    trials = {"base": {k: r for k, r in control.items() if r["name"] == "ms-05719"}}
    for name in NAMES[1:]:
        file = name + ".csv"
        trial = verify(data / file, load(HERE / file))
        require(trial.keys() == trials["base"].keys() and len(trial) == 12, "场景变化")
        trials[name] = trial
    return trials


def gate(trials):
    for name, trial in trials.items():
        base = trials["base"]
        worse = lost(base, trial)
        yield {
            "trial": name,
            "worse": len(worse),
            "better": len(lost(trial, base)),
            "v1_worse": len(lost(v1, trial)),
            "history_worse": len(lost(frozen, trial)),
            "wait_worse": sum(m == "max_wait_ms" for _, m in worse),
            "worst_ms": max(float(r["max_wait_ms"]) for r in trial.values()),
            "sent": sum(int(r["sent_bytes"]) for r in trial.values()),
            "queue_drops": sum(int(r["net_queue_dropped"]) for r in trial.values()),
        }


def main(folder):
    metrics = list(gate(matrix(folder)))
    for row in metrics:
        print(*row.values())
    changes = read(HERE / "changes.csv")
    composition = Counter((r["worse_cursor"], r["worse_state"]) for r in changes)
    require(len(changes) == metrics[1]["worse"], "退步数不符")
    print("退步中的抽签与其余状态", composition)
    if folder != HERE:
        for name in ("front-cross.csv", "rs-cross.csv"):
            verify(folder / "cross" / name, load(HERE / name))
        require(
            read(folder / "cross/draws.csv") == read(HERE / "draws.csv"), "交换位置不符"
        )
        save(folder / "gate.csv", metrics)
    if (HERE / "gate.csv").exists():
        require(
            [list(map(str, r.values())) for r in metrics]
            == [list(r.values()) for r in read(HERE / "gate.csv")],
            "评分变化",
        )


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE)
