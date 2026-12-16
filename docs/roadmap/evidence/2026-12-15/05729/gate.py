"""复用原严格计分器。判断一份累积表下一步允许检查的范围，不启动仿真。"""
import argparse
import sys
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "05719/bounds"))
from score import control, frozen, load, lost

TARGET = "1e6802d059e9f2e4"
LINE = {key for key in control if control[key]["name"] == control[TARGET]["name"]}


@dataclass(frozen=True)
class Result:
    stage: str
    gains: int
    historical: int


def review(rows):
    keys = set(rows)
    if TARGET not in keys or not keys <= control.keys():
        raise ValueError("缺首场或混入不在基线的世界")
    if keys - LINE and not LINE <= keys:
        raise ValueError("同线路尚未测完，不能扩大")
    old = {key: control[key] for key in keys}
    prior = {key: frozen[key] for key in keys}
    regressions = lost(old, rows)
    if regressions:
        raise ValueError(f"发现 {len(regressions)} 项退步，停止扩大。{sorted(regressions)[:8]}")
    gains = lost(rows, old)
    if (TARGET, "max_wait_ms") not in gains:
        raise ValueError("首场的最长等待尚未缩短")
    if keys == control.keys():
        stage = "complete"
    elif LINE <= keys:
        stage = "suite"
    else:
        stage = "line"
    return Result(stage, len(gains), len(lost(prior, rows)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    args = parser.parse_args()
    try:
        rows = load(args.results)
        result = review(rows)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    allowed = {"line": "继续同线路", "suite": "可验其余线路", "complete": "横带对照全套通过"}
    print(f"{len(rows)} 场，相对横带改善 {result.gains} 项，退步 0 项。"
          f"相对历史冻结表仍退 {result.historical} 项。{allowed[result.stage]}")


if __name__ == "__main__":
    main()
