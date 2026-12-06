#!/usr/bin/env python3
"""量尺：容量估计是被哪一类样本推上去的，下界样本高估了多少，估计偏高和冻结有多大关系。只打印汇总。

背景（2026-12-05，`docs/research/V1-estimate-bias.md`）：现状里容量估计有 67–97% 的时间高于真实带宽，小帧的“容量”
样本在充当配重；只拿掉往下拉的小帧样本，估计就飘上去，冻结变多。这把尺子用产品真正用的数回答三件事：
1. 下界样本（“链路至少这么宽”）比真实带宽高多少，按包数和到达跨度分；
2. 估计往上走的量里，每一类样本各占多少，其中把估计推到真实带宽以上的部分各占多少；
3. 画面变化那一刻估计比真实带宽高多少，和冻结的关系：各档里每分钟冻结几次。

输入是 `tests/ms_traces.rs`（`PEERDESK_FRAMES_DIR`、`PEERDESK_FEATURES_DIR`、`PEERDESK_EVENTS`）或
`tests/gate_replica.rs`（`PEERDESK_GATE_OUT`）写出的 `前缀.measures.csv`；同一前缀的特征表（`前缀.csv`，真实带宽）
和冻结事件（`前缀.events.txt`）有就用，没有特征表时真实带宽用 `--truth-mbps`。

用法：
    python3 -I scripts/estimate-movers.py --truth-mbps 20 窄带=目录/'ms-*.measures.csv' 复刻=目录/'gate-*.measures.csv'

口径：
- 样本值是记录里的 `sample_bps`：下界样本已经取过“收包速率和发送速率里小的那个”。每一步实际涨了多少是
  `capacity_after_bps − capacity_before_bps`，单步涨幅的上限已经算在里面。
- “够格的包串”：按发出时的节奏要发 15 ms 以上，并且到达不少于 3 个包（字节 ÷ 节奏器速率），和
  `crates/core/src/scale.rs` 的 `KEY_MEASURE_MIN_PACKETS`、`KEY_MEASURE_MIN_US` 同一个定义。
  表里另外按到达跨度（15 ms）分一次，因为闸门影响的是到达跨度。
- “推到真实带宽以上的部分”：这一步涨的量里，落在 max(涨之前的估计, 真实带宽) 以上的那一段。
- “两次测量之间”：上一次测量处理完到下一次测量处理前，估计自己变了多少（不是由帧测量引起的，例如丢包、超时）。
"""

import argparse
import bisect
import csv
import glob
import os
import re
import sys

MIN_PACKETS = 3
MIN_US = 15_000
BUCKETS = ((0.0, 1.0, "不高于真实"), (1.0, 1.2, "1–1.2 倍"), (1.2, 1.5, "1.2–1.5 倍"), (1.5, float("inf"), "高于 1.5 倍"))


class Run:
    def __init__(self, path, truth_bps):
        stem = path[: -len(".measures.csv")]
        self.rows = []
        with open(path, newline="", encoding="utf-8") as f:
            for r in csv.DictReader(f):
                self.rows.append(
                    {
                        "at": int(r["at_us"]),
                        "probe": r["probe"] == "1",
                        "arrived": int(r["arrived"]),
                        "bytes": int(r["bytes"]),
                        "recv_span": int(r["recv_span_us"]),
                        "pace": int(r["pace_bytes_per_s"]),
                        "verdict": r["verdict"],
                        "sample": int(r["sample_bps"]),
                        "before": int(r["capacity_before_bps"]),
                        "after": int(r["capacity_after_bps"]),
                    }
                )
        self.rows.sort(key=lambda r: r["at"])
        self.times = [r["at"] for r in self.rows]
        self.truth_bps = truth_bps
        self.feature_us, self.true_rate = [], []
        if os.path.exists(stem + ".csv"):
            with open(stem + ".csv", newline="", encoding="utf-8") as f:
                for r in csv.DictReader(f):
                    # 复刻的同名 `.csv` 是逐帧表，不是特征表
                    if "t_ms" not in r:
                        break
                    self.feature_us.append(int(r["t_ms"]) * 1000)
                    self.true_rate.append(int(r["true_rate_bps"]))
        self.freezes = []
        if os.path.exists(stem + ".events.txt"):
            with open(stem + ".events.txt", encoding="utf-8") as f:
                for line in f:
                    m = re.search(r"画面在 (\d+) ms 变了", line)
                    if m:
                        self.freezes.append(int(m.group(1)) * 1000)

    def truth(self, at_us):
        if not self.feature_us:
            return self.truth_bps
        i = bisect.bisect_right(self.feature_us, at_us) - 1
        if i < 0:
            return None
        return self.true_rate[i] or None

    def estimate(self, at_us):
        i = bisect.bisect_right(self.times, at_us) - 1
        return self.rows[i]["after"] if i >= 0 else None


def kind(r):
    """样本的类别：下界按包数和到达跨度分四类，其余按判定。"""
    if r["probe"]:
        return "探测"
    if r["verdict"] != "下界":
        return r["verdict"] or "无判定"
    packets = "不到 5 包" if r["arrived"] < MIN_PACKETS else "5 包以上"
    span = "跨度不到 15 ms" if r["recv_span"] < MIN_US else "跨度 15 ms 以上"
    return f"下界：{packets}，{span}"


def grade(r):
    """和 scale.rs 同一个定义的“够格的包串”。节奏器速率是 0（不限速）时只看包数。"""
    if r["arrived"] < MIN_PACKETS:
        return False
    return r["pace"] == 0 or r["bytes"] * 1_000_000 // r["pace"] >= MIN_US


def percent(part, whole):
    return f"{100 * part / whole:.0f}%" if whole else "无"


def report(label, runs):
    print(f"\n# {label}（{len(runs)} 次运行）")

    # 表 1：下界样本高估多少
    ratios = {}
    for run in runs:
        for r in run.rows:
            if r["probe"] or r["verdict"] != "下界":
                continue
            truth = run.truth(r["at"])
            if not truth:
                continue
            ratio = r["sample"] / truth
            ratios.setdefault(kind(r), []).append(ratio)
            ratios.setdefault("下界：够格的包串（3 包、按节奏发 15 ms）" if grade(r) else "下界：不够格", []).append(ratio)
    print("\n== 表 1：下界样本的样本值 ÷ 真实带宽（产品实际用的数）")
    print("| 类别 | 个数 | 高于真实 | 高于 1.3 倍 | 高于 2 倍 | p50 | p90 |")
    print("|---|---|---|---|---|---|---|")
    for name in sorted(ratios):
        v = sorted(ratios[name])
        n = len(v)
        print(
            f"| {name} | {n} | {percent(sum(x > 1 for x in v), n)} | {percent(sum(x > 1.3 for x in v), n)} | "
            f"{percent(sum(x > 2 for x in v), n)} | {v[n // 2]:.2f} | {v[min(n - 1, n * 9 // 10)]:.2f} |"
        )

    # 表 2：往上走的量各类占多少
    up, above, count, down = {}, {}, {}, {}
    for run in runs:
        prev = None
        for r in run.rows:
            truth = run.truth(r["at"])
            if prev is not None and r["before"] != prev:
                moved = r["before"] - prev
                book = up if moved > 0 else down
                book["两次测量之间"] = book.get("两次测量之间", 0) + abs(moved)
                if moved > 0:
                    count["两次测量之间"] = count.get("两次测量之间", 0) + 1
                    if truth:
                        above["两次测量之间"] = above.get("两次测量之间", 0) + max(0, r["before"] - max(prev, truth))
            prev = r["after"]
            moved = r["after"] - r["before"]
            if moved == 0:
                continue
            name = kind(r)
            if moved > 0:
                up[name] = up.get(name, 0) + moved
                count[name] = count.get(name, 0) + 1
                if truth:
                    above[name] = above.get(name, 0) + max(0, r["after"] - max(r["before"], truth))
            else:
                down[name] = down.get(name, 0) - moved
    total_up, total_above, total_down = sum(up.values()), sum(above.values()), sum(down.values())
    print("\n== 表 2：容量估计往上走的量，每一类占多少")
    print("| 类别 | 次数 | 占往上走的总量 | 占“推到真实带宽以上”的总量 |")
    print("|---|---|---|---|")
    for name in sorted(up, key=lambda k: -up[k]):
        print(f"| {name} | {count.get(name, 0)} | {percent(up[name], total_up)} | {percent(above.get(name, 0), total_above)} |")
    print(f"往上走的总量里，推到真实带宽以上的部分占 {percent(total_above, total_up)}。")
    print("\n== 表 2b：容量估计往下走的量，每一类占多少")
    print("| 类别 | 占往下走的总量 |")
    print("|---|---|")
    for name in sorted(down, key=lambda k: -down[k]):
        print(f"| {name} | {percent(down[name], total_down)} |")

    # 表 4：够格的包串够不够多
    minutes = sum((run.rows[-1]["at"] - run.rows[0]["at"]) for run in runs if run.rows) / 60e6
    graded = [r for run in runs for r in run.rows if not r["probe"] and grade(r)]
    gaps = []
    for run in runs:
        times = [r["at"] for r in run.rows if not r["probe"] and grade(r)]
        edges = ([run.rows[0]["at"]] if run.rows else []) + times + ([run.rows[-1]["at"]] if run.rows else [])
        gaps += [b - a for a, b in zip(edges, edges[1:])]
    gaps.sort()
    frames = sum(1 for run in runs for r in run.rows if not r["probe"])
    print("\n== 表 4：够格的包串（3 包、按节奏发 15 ms）有多少")
    if minutes > 0 and gaps:
        pick = lambda p: gaps[min(len(gaps) - 1, len(gaps) * p // 100)] / 1e6
        verdicts = {}
        for r in graded:
            verdicts[r["verdict"]] = verdicts.get(r["verdict"], 0) + 1
        split = "，".join(f"{k} {v}" for k, v in sorted(verdicts.items(), key=lambda kv: -kv[1]))
        print(
            f"帧测量 {frames} 次，其中够格 {len(graded)} 次（{percent(len(graded), frames)}），每分钟 {len(graded) / minutes:.0f} 次；"
            f"相邻两次够格的包串隔多久：p50 {pick(50):.1f} 秒，p90 {pick(90):.1f} 秒，最长 {gaps[-1] / 1e6:.1f} 秒。"
        )
        print(f"够格的包串的判定：{split}。")

    # 表 3：估计偏高和冻结
    if not any(run.freezes for run in runs):
        return
    exposure = [0] * len(BUCKETS)
    freezes = [0] * len(BUCKETS)

    def bucket(ratio):
        for i, (lo, hi, _) in enumerate(BUCKETS):
            if lo < ratio <= hi or (i == 0 and ratio <= hi):
                return i
        return len(BUCKETS) - 1

    for run in runs:
        for a, b in zip(run.rows, run.rows[1:]):
            truth = run.truth(a["at"])
            if truth:
                exposure[bucket(a["after"] / truth)] += min(b["at"] - a["at"], 200_000)
        for at in run.freezes:
            est, truth = run.estimate(at), run.truth(at)
            if est and truth:
                freezes[bucket(est / truth)] += 1
    print("\n== 表 3：画面变化那一刻容量估计 ÷ 真实带宽，和冻结")
    print("| 估计 ÷ 真实 | 时间占比 | 冻结次数 | 占全部冻结 | 每分钟冻结 |")
    print("|---|---|---|---|---|")
    for i, (_, _, name) in enumerate(BUCKETS):
        minutes = exposure[i] / 60e6
        rate = f"{freezes[i] / minutes:.1f}" if minutes > 0 else "无"
        print(f"| {name} | {percent(exposure[i], sum(exposure))} | {freezes[i]} | {percent(freezes[i], sum(freezes))} | {rate} |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("groups", nargs="+", metavar="组名=通配")
    parser.add_argument("--truth-mbps", type=float, help="没有特征表的运行用这个真实带宽")
    args = parser.parse_args()
    truth = args.truth_mbps * 1_000_000 if args.truth_mbps else None
    for group in args.groups:
        label, pattern = group.split("=", 1)
        paths = sorted(glob.glob(pattern))
        if not paths:
            sys.exit(f"没有文件：{pattern}")
        report(label, [Run(p, truth) for p in paths])


if __name__ == "__main__":
    main()
