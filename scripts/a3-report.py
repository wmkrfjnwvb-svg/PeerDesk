#!/usr/bin/env python3
"""A3-4：按网络类型出报告（docs/research/Q-redesign/a3-plan.md 第 4 节）。

用法：scripts/a3-report.py <总体目录> <batch 的结果 CSV> [--title 标题]
- 总体目录是 `population` 例子写出的目录（读 index.csv 和 manifest.txt）；
- 结果 CSV 是 `batch` 跑这个目录的输出。

报告：
- 头：清单的哈希、AQM 档、世界数，和“没有覆盖”的说明；
- 每格一行：冻结、最长等待、按时间的码率中位和 5% 分位、停下后没变清晰的阶段数、变清晰的中位时间、首帧；
  均值 ± 两倍标准误，冻结和最长等待另给 95% 分位（用户记住的是最差的几次）；
- 再按 A 端、B 端、公网类型各汇总一次，按标签（core 核心用户、relay 中继）汇总，最后是总体；
- 可信度低的类型（Starlink、酒店、切网络、蜂窝的合成部分）标出来。
每个数都能追到世界：结果 CSV 的 world_hash 对 index.csv。
"""

import csv
import math
import sys
from collections import defaultdict

LOW = {"starlink": "低", "hotel": "低", "cellular": "中低"}


def mean_2se(v):
    if not v:
        return "—"
    m = sum(v) / len(v)
    if len(v) < 2:
        return f"{m:.2f}"
    sd = math.sqrt(sum((x - m) ** 2 for x in v) / (len(v) - 1))
    return f"{m:.2f} ± {2 * sd / math.sqrt(len(v)):.2f}"


def p95(v):
    if not v:
        return "—"
    v = sorted(v)
    return f"{v[min(len(v) - 1, int(0.95 * (len(v) - 1) + 0.5))]:.0f}"


def median(v):
    if not v:
        return "—"
    v = sorted(v)
    return f"{v[len(v) // 2]:.0f}"


def num(x):
    try:
        return float(x)
    except (TypeError, ValueError):
        return None


def summarize(rows):
    fz = [num(r["freezes"]) for r in rows if num(r["freezes"]) is not None]
    st = [num(r.get("stalls")) for r in rows if num(r.get("stalls")) is not None]
    l50 = [num(r.get("picture_latency_p50_ms")) for r in rows if num(r.get("picture_latency_p50_ms")) is not None]
    l95 = [num(r.get("picture_latency_p95_ms")) for r in rows if num(r.get("picture_latency_p95_ms")) is not None]
    mw = [num(r["max_wait_ms"]) for r in rows if num(r["max_wait_ms"]) is not None]
    r50 = [num(r["rate_time_p50_kbps"]) for r in rows if num(r["rate_time_p50_kbps"]) is not None]
    r5 = [num(r["rate_time_p5_kbps"]) for r in rows if num(r["rate_time_p5_kbps"]) is not None]
    fp = [num(r["first_picture_ms"]) for r in rows if num(r["first_picture_ms"]) is not None]
    unsharp, sharp = [], []
    for r in rows:
        parts = [p for p in (r.get("sharp_ms") or "").split(";") if p]
        unsharp.append(sum(1 for p in parts if p == "-"))
        sharp.extend(float(p) for p in parts if p != "-")
    errors = sum(1 for r in rows if r.get("error"))
    return [
        str(len(rows)),
        mean_2se(st),
        p95(st),
        median(l50),
        median(l95),
        mean_2se(fz),
        mean_2se(mw),
        p95(mw),
        median(r50),
        median(r5),
        mean_2se(unsharp),
        median(sharp),
        mean_2se(fp),
        str(errors),
    ]


HEAD = (
    "| {k} | 世界 | 卡顿（次） | 卡顿 95% | 画面延迟中位 ms | 画面延迟 95% ms | 冻结（绝对，门槛用） | 最长等待 ms | 最长等待 95% | 码率中位 kbps | 码率 5% kbps "
    "| 没变清晰的停下（个） | 变清晰中位 ms | 首帧 ms | 出错 |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"
)


def table(title, key, groups):
    out = [f"\n## {title}\n", HEAD.format(k=key)]
    for name in sorted(groups):
        out.append("| " + " | ".join([name] + summarize(groups[name])) + " |")
    return "\n".join(out)


def main():
    pop, results = sys.argv[1], sys.argv[2]
    title = "A3 总体的结果"
    if "--title" in sys.argv:
        title = sys.argv[sys.argv.index("--title") + 1]
    meta = dict(
        line.split(" ", 1) for line in open(f"{pop}/manifest.txt").read().splitlines() if " " in line
    )
    index = {r["world_hash"]: r for r in csv.DictReader(open(f"{pop}/index.csv"))}
    rows = []
    missing = 0
    for r in csv.DictReader(open(results)):
        i = index.get(r["world_hash"])
        if i is None:
            missing += 1
            continue
        r.update({k: i[k] for k in ("cell", "a", "b", "public", "tags")})
        rows.append(r)
    by = lambda f: _group(rows, f)
    print(f"# {title}\n")
    print(
        f"清单哈希 `{meta.get('manifest_hash', '?')}`，AQM {meta.get('aqm', '?')}，标签 {meta.get('tag', '?')}，"
        f"种子 {meta.get('seeds', '?')}；{len(rows)} 个世界（清单 {meta.get('worlds', '?')} 个"
        + (f"，结果里有 {missing} 行不在索引里" if missing else "")
        + "）。\n"
    )
    print("- 会话：L1（真 H.264），720p、30 帧，办公负载 33 秒；均值 ± 两倍标准误，95% 是世界之间的 95% 分位。")
    print("- **卡顿**：画面变化到显示的等待减去这条路的基础单程（五段固定传播延迟之和）超过 200 ms 的次数；跨洋、中继跨洋以它为主。"
          "**画面延迟**：等待本身，每个世界取中位和 95% 分位，表里是各世界的中位。**冻结（绝对）**：等待超过 200 ms，现有门槛用的定义，"
          "跨洋时含物理延迟，不可比（a3-plan 第 15 节）。")
    print("- 可信度低的类型：Starlink（速率和丢包是假设）、酒店（没有现代公开测量）、蜂窝（合成的是 4G 一档；UCC 4G、Lumos5G、5Gophers 是吞吐不是容量，上行都是合成的）、切网络（中断时长是假设）。")
    print("- **没有覆盖**：Wi-Fi 最差 1% 的分钟（清华 MobiSys 2016 的 P99 分钟均值 > 250 ms，原文没有持续时长的分布，a3-plan 第 13 节）。5G 是 2019 年美国第一代 5G、只有下行（Lumos5G 毫米波一个城区；5Gophers 三家运营商开车、步行，延迟用它的毫米波 ping），不代表今天的网络，也不代表中国的 5G。")
    print("- 5G 的延迟：毫米波到第一跳的 ping 往返一半当单程，每秒一个（假设上下行对称）；一秒之内的抖动没有。")
    print(table("每格", "格", by(lambda r: r["cell"])))
    print(table("按 A 端（被控端）接入", "A 端", by(lambda r: r["a"] + (f"（可信度{LOW[r['a']]}）" if r["a"] in LOW else ""))))
    print(table("按 B 端（控制端）接入", "B 端", by(lambda r: r["b"] + (f"（可信度{LOW[r['b']]}）" if r["b"] in LOW else ""))))
    print(table("按公网", "公网", by(lambda r: r["public"])))
    tagged = defaultdict(list)
    for r in rows:
        for t in (r["tags"] or "").split(";"):
            if t:
                tagged[t].append(r)
    if tagged:
        print(table("按标签（core 是核心用户的格子，relay 是中继）", "标签", tagged))
    print(table("总体", "总体", {"全部": rows}))


def _group(rows, f):
    g = defaultdict(list)
    for r in rows:
        g[f(r)].append(r)
    return g


if __name__ == "__main__":
    main()
