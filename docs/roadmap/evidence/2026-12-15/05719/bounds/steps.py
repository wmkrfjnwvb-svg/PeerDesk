"""在固定提交的函数追踪中核对第 694 份反馈的去向，忽略机器耗时。"""

import csv
import gzip
import sys
from pathlib import Path

from measure import HERE, read, require


def check(folder):
    expected = read(HERE / "steps.csv")
    steps = {row["step"] for row in expected}
    require(len(steps) == len(expected) == 9, "归档步骤不全")
    selected = []
    with gzip.open(folder / "network.csv.gz", "rt", encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f):
            if row["step"] in steps:
                del row["elapsed_ns"]
                selected.append(row)
                if len(selected) == len(expected):
                    break
    require(selected == expected, "第 694 份反馈的调用顺序、证据或入参已经改变")
    print("起探用原始候选，像素确认用同一帧的独立下界，9 个步骤均与归档一致")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
