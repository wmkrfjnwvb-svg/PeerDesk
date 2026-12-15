"""只读一场新结果。目标严格改善、其余逐项无退步时才建议扩大验证。"""

import argparse
import re
import runpy
import sys
from pathlib import Path

RULES = runpy.run_path(str(Path(__file__).with_name("paired-compare.py")))


def improved(old, new, metric):
    worse = RULES["worse"]
    if metric in RULES["LOWER"] + RULES["HIGHER"] and not metric.startswith("seg_"):
        return worse(new[metric], old[metric], metric in RULES["LOWER"])
    segment = re.fullmatch(
        r"(sharp_ms|seg_mean_queue_ms|seg_max_queue_ms)\[([0-9]+)\]", metric
    )
    if segment:
        name, index = segment.groups()
        a, b = (r[name].split(";") for r in (old, new))
        if int(index) < len(a) == len(b):
            return worse(b[int(index)], a[int(index)], True)
    raise ValueError(f"目标指标或阶段不存在 {metric}")


def check(history, candidate, metric):
    load = RULES["load_strict"]
    new = load(candidate)
    if len(new) != 1:
        raise ValueError("新结果必须恰有一个世界")
    key, row = next(iter(new.items()))
    if row["codec"] != "h264":
        raise ValueError("只支持软件 H.264")
    prior = load(history)
    if key not in prior:
        raise ValueError(f"历史缺少 {key}，不能换种子对照")
    old = {key: prior[key]}
    regressions = RULES["regressions"]
    lost = list(regressions(old, new))
    gained = list(regressions(new, old))
    print(f"{key} {row['name']} seed={row['seed']}，退 {len(lost)}，进 {len(gained)}")
    if lost:
        print(*lost, sep="\n", file=sys.stderr)
        return False
    if not improved(prior[key], row, metric):
        print(f"{metric} 未改善，继续分析本场", file=sys.stderr)
        return False
    print(f"{metric} 改善，可扩大验证。未启动其他仿真。")
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("history", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("metric")
    args = parser.parse_args()
    try:
        return 0 if check(args.history, args.candidate, args.metric) else 1
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
