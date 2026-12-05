#!/usr/bin/env python3
"""量尺：每次冻结之前估计器在干什么；小帧的“容量”样本出现时延迟有没有在涨。只打印汇总。

用途（2026-12-05，`docs/research/V1-sendgate.md`）：改“哪些帧可以把容量估计往下拉”的规则时，窄带轨迹的冻结变多。
要回答两件事：
1. 多出来的冻结之前，估计比真实带宽高了多久（没及时降下来），那段时间里被新规则丢掉了几个小帧样本；
2. 小帧样本出现时首包单程延迟有没有比平时高。真瓶颈在排队，延迟会涨；按拍放行的闸门只拖帧尾，首包不受影响。
   两类分得开，“延迟在涨才允许小帧下拉”才可行。

输入是 `tests/ms_traces.rs` 写出的三份文件（同一个目录、同一个前缀 `名字-种子`）：
    PEERDESK_TRACES=ms-02683,ms-02560 PEERDESK_SEEDS=12 PEERDESK_EVENTS=1 \\
      PEERDESK_FRAMES_DIR=目录 PEERDESK_FEATURES_DIR=目录 \\
      cargo test -p peerdesk-e2e --release --test ms_traces microsoft_traces -- --ignored --exact --nocapture
- `名字-种子.frames.csv`：逐帧表（发送、到达时刻，判定，判定后的容量估计）；
- `名字-种子.csv`：特征表（真实带宽、瓶颈里真实排着多久）；
- `名字-种子.events.txt`：冻结事件。

用法：
    python3 -I scripts/freeze-leadup.py --before 改前目录 --after 改后目录 [--list]
    python3 -I scripts/freeze-leadup.py --samples 窄带=改前目录/'*.frames.csv' --samples 复刻=目录/'gate-*.csv' --truth-mbps 20

口径（都是这把尺子自己的定义，不是产品里的阈值）：
- “多出来的冻结”：改后有、改前同一条轨迹同一个种子在前后 1 秒内没有的冻结。两次运行从第一次判定不同起就分叉，
  所以只能按时刻对，对不上的算多出来或者消失。
- “估计偏高多久”：从画面变化那一刻往回数，容量估计连续高于真实带宽的时间（最多看 5 秒）。
- “延迟在涨”：画面变化前 300 ms 里，帧的首包单程延迟（到达减发出）最大值比此前 3 秒的最小值高出 10 ms 以上。
  轨迹的链路抖动是 ±3 ms，10 ms 是它的 3 倍多。真实排队时间（特征表里的真值）同样算一遍，作对照。
- “被丢掉的小帧样本”：改后的运行里，画面变化前 2 秒内判成“跨度太短”或“包太少”、到达跨度不少于 4 ms、
  按“字节 ÷ 到达跨度”算出的速率低于当时估计 0.7 倍的帧。这是近似：产品里的速率不含第一个包，还要过抖动那一关。
"""

import argparse
import bisect
import csv
import glob
import os
import re
import statistics
import sys

RISE_US = 10_000
WINDOW_US = 300_000
BASE_US = 3_000_000
MATCH_MS = 1_000
SMALL_SPAN_US = 15_000
OLD_MIN_SPAN_US = 4_000
DROP = 0.7


def num(text):
    return int(text) if text else None


class Run:
    """一次运行：逐帧表、特征表（可以没有）、冻结事件（可以没有）。"""

    def __init__(self, frames_path, truth_bps):
        stem = frames_path[: -len(".frames.csv")] if frames_path.endswith(".frames.csv") else None
        self.name = os.path.basename(stem or frames_path)
        self.frames = []
        with open(frames_path, newline="", encoding="utf-8") as f:
            for row in csv.DictReader(f):
                send, arrive, last = num(row["first_send_us"]), num(row["first_arrival_us"]), num(row["last_arrival_us"])
                if send is None:
                    continue
                self.frames.append(
                    {
                        "send": send,
                        "owd": arrive - send if arrive is not None else None,
                        "span": last - arrive if arrive is not None and last is not None else None,
                        "bytes": int(row["bytes"]),
                        "before": num(row["link_bps"]),
                        "after": num(row["capacity_after_bps"]),
                        "verdict": row["verdict"],
                    }
                )
        self.frames.sort(key=lambda r: r["send"])
        self.sends = [r["send"] for r in self.frames]
        self.truth_bps = truth_bps
        self.feature_us, self.true_rate, self.true_queue = [], [], []
        if stem and os.path.exists(stem + ".csv"):
            with open(stem + ".csv", newline="", encoding="utf-8") as f:
                for row in csv.DictReader(f):
                    self.feature_us.append(int(row["t_ms"]) * 1000)
                    self.true_rate.append(int(row["true_rate_bps"]))
                    self.true_queue.append(int(row["true_queue_us"]))
        self.freezes = []
        if stem and os.path.exists(stem + ".events.txt"):
            with open(stem + ".events.txt", encoding="utf-8") as f:
                for line in f:
                    m = re.search(r"画面在 (\d+) ms 变了，等了 (\d+) ms", line)
                    if m:
                        self.freezes.append((int(m.group(1)), int(m.group(2))))

    def truth(self, at_us):
        """这一刻的真实带宽（比特每秒）；不知道返回 None，不限速返回无穷大。"""
        if not self.feature_us:
            return self.truth_bps
        i = bisect.bisect_right(self.feature_us, at_us) - 1
        if i < 0:
            return None
        return self.true_rate[i] or float("inf")

    def estimate(self, at_us):
        """这一刻的容量估计：最近一个带判定的帧判完之后的值。"""
        i = bisect.bisect_right(self.sends, at_us) - 1
        while i >= 0:
            after = self.frames[i]["after"]
            if after is not None:
                return after
            i -= 1
        return None

    def window(self, start_us, end_us):
        return self.frames[bisect.bisect_left(self.sends, start_us) : bisect.bisect_right(self.sends, end_us)]

    def owd_rise(self, at_us):
        """`at_us` 前 300 ms 里首包单程延迟的最大值，减去再往前 3 秒的最小值；帧不够返回 None。"""
        recent = [r["owd"] for r in self.window(at_us - WINDOW_US, at_us) if r["owd"] is not None]
        base = [r["owd"] for r in self.window(at_us - BASE_US, at_us - WINDOW_US - 1) if r["owd"] is not None]
        if not recent or not base:
            return None
        return max(recent) - min(base)

    def queue_rise(self, at_us):
        """真实排队时间：前 300 ms 的最大值减去再往前 3 秒的最小值。"""
        if not self.feature_us:
            return None
        lo = bisect.bisect_left(self.feature_us, at_us - BASE_US)
        mid = bisect.bisect_left(self.feature_us, at_us - WINDOW_US)
        hi = bisect.bisect_right(self.feature_us, at_us)
        if lo >= mid or mid >= hi:
            return None
        return max(self.true_queue[mid:hi]) - min(self.true_queue[lo:mid])

    def over_for_us(self, at_us):
        """从 `at_us` 往回，估计连续高于真实带宽多久（最多 5 秒）。此刻就不高返回 0；不知道返回 None。"""
        frames = self.window(at_us - 5_000_000, at_us)
        since = None
        for r in reversed(frames):
            truth = self.truth(r["send"])
            if r["after"] is None or truth is None:
                continue
            if r["after"] <= truth:
                break
            since = r["send"]
        if since is None:
            est, truth = self.estimate(at_us), self.truth(at_us)
            return None if est is None or truth is None else 0
        return at_us - since

    def over_share(self, factor):
        """全程里容量估计高于真实带宽 `factor` 倍的时间占比（按帧间隔加权，间隔最多算 200 ms）；算不出返回 None。"""
        total = over = 0
        for prev, r in zip(self.frames, self.frames[1:]):
            truth = self.truth(prev["send"])
            if prev["after"] is None or truth is None:
                continue
            dt = min(r["send"] - prev["send"], 200_000)
            total += dt
            if prev["after"] > factor * truth:
                over += dt
        return over / total if total else None

    def dropped_small(self, at_us):
        count = 0
        for r in self.window(at_us - 2_000_000, at_us):
            if r["verdict"] not in ("跨度太短", "包太少") or not r["span"] or r["span"] < OLD_MIN_SPAN_US:
                continue
            if r["before"] and r["bytes"] * 8_000_000 / r["span"] < DROP * r["before"]:
                count += 1
        return count


def load(pattern, truth_bps):
    paths = sorted(glob.glob(pattern))
    if not paths:
        sys.exit(f"没有文件：{pattern}")
    return [Run(p, truth_bps) for p in paths]


def median(values, unit=1.0):
    values = [v for v in values if v is not None]
    return f"{statistics.median(values) / unit:.0f}" if values else "无"


def share(flags):
    flags = [f for f in flags if f is not None]
    return f"{sum(flags)}/{len(flags)}" if flags else "无"


def trace_of(name):
    return name.rsplit("-", 1)[0]


def freezes_report(before_dir, after_dir, listing):
    before = {r.name: r for r in load(os.path.join(before_dir, "*.frames.csv"), None)}
    after = {r.name: r for r in load(os.path.join(after_dir, "*.frames.csv"), None)}
    names = sorted(set(before) & set(after))
    rows = {}
    for name in names:
        b, a = before[name], after[name]
        row = rows.setdefault(trace_of(name), {"runs": 0, "before": 0, "after": 0, "gone": 0, "extra": [], "kept": []})
        row["runs"] += 1
        row["before"] += len(b.freezes)
        row["after"] += len(a.freezes)
        row["gone"] += sum(1 for t, _ in b.freezes if all(abs(t - u) > MATCH_MS for u, _ in a.freezes))
        for since_ms, wait_ms in a.freezes:
            at = since_ms * 1000
            est, truth = a.estimate(at), a.truth(at)
            owd, queue = a.owd_rise(at), a.queue_rise(at)
            item = {
                "name": name,
                "since_ms": since_ms,
                "wait_ms": wait_ms,
                "ratio": est / truth if est and truth else None,
                "over_us": a.over_for_us(at),
                "dropped": a.dropped_small(at),
                "owd_rise": owd,
                "queue_rise": queue,
            }
            extra = all(abs(since_ms - t) > MATCH_MS for t, _ in b.freezes)
            row["extra" if extra else "kept"].append(item)

    print("== 表 1：冻结次数（合计，括号里是运行次数）")
    print("| 轨迹 | 改前 | 改后 | 改后多出来 | 改前有改后没有 |")
    print("|---|---|---|---|---|")
    for trace, row in rows.items():
        print(f"| {trace}（{row['runs']}） | {row['before']} | {row['after']} | {len(row['extra'])} | {row['gone']} |")

    print("\n== 表 1b：全程里容量估计高于真实带宽的时间占比（各次运行的均值）：高于 1 倍 / 1.2 倍 / 1.5 倍 / 2 倍")
    print("| 轨迹 | 改前 | 改后 |")
    print("|---|---|---|")
    for trace in rows:
        cells = []
        for runs in (before, after):
            parts = []
            for factor in (1.0, 1.2, 1.5, 2.0):
                values = [v for n in names if trace_of(n) == trace for v in [runs[n].over_share(factor)] if v is not None]
                parts.append(f"{100 * statistics.mean(values):.0f}%" if values else "无")
            cells.append(" / ".join(parts))
        print(f"| {trace} | {cells[0]} | {cells[1]} |")

    for label, key in (("改后多出来的冻结", "extra"), ("改前改后都有的冻结（对照）", "kept")):
        print(f"\n== 表 2：{label}，画面变化那一刻")
        print(
            "| 轨迹 | 次数 | 估计高于真实带宽的次数 | 估计÷真实 中位 | 估计偏高了多久 中位 ms | "
            "前 2 秒被丢掉的小帧样本 中位（有的次数） | 前 300 ms 首包延迟在涨 | 前 300 ms 真实排队在涨 |"
        )
        print("|---|---|---|---|---|---|---|---|")
        for trace, row in rows.items():
            items = row[key]
            ratios = [i["ratio"] for i in items if i["ratio"] is not None]
            print(
                f"| {trace} | {len(items)} | {share([i['ratio'] > 1 for i in items if i['ratio'] is not None])} | "
                f"{statistics.median(ratios):.2f} | " if ratios else f"| {trace} | {len(items)} | 无 | 无 | ",
                end="",
            )
            print(
                f"{median([i['over_us'] for i in items], 1000)} | "
                f"{median([i['dropped'] for i in items])}（{share([i['dropped'] > 0 for i in items])}） | "
                f"{share([i['owd_rise'] >= RISE_US for i in items if i['owd_rise'] is not None])} | "
                f"{share([i['queue_rise'] >= RISE_US for i in items if i['queue_rise'] is not None])} |"
            )

    if listing:
        print("\n== 明细：改后多出来的冻结")
        print("运行  变化时刻ms  等了ms  估计÷真实  偏高ms  丢掉的小帧样本  首包延迟涨ms  真实排队涨ms")
        for row in rows.values():
            for i in row["extra"]:
                fmt = lambda v, unit=1000: "无" if v is None else f"{v / unit:.0f}"
                ratio = "无" if i["ratio"] is None else f"{i['ratio']:.2f}"
                print(
                    f"{i['name']}  {i['since_ms']}  {i['wait_ms']}  {ratio}  {fmt(i['over_us'])}  "
                    f"{i['dropped']}  {fmt(i['owd_rise'])}  {fmt(i['queue_rise'])}"
                )


def samples_report(groups, truth_bps):
    print("== 表 3：小帧的“容量”样本（到达跨度不到 15 ms）出现时，首包单程延迟有没有比此前 3 秒的最小值高出 10 ms")
    print("“该降”= 真实带宽低于当时估计的 0.7 倍（样本说对了）；“不该降”= 真实带宽不低于估计的 0.7 倍（样本说错了）。")
    print("| 组 | 运行 | 小帧容量样本 | 该降：延迟在涨 / 总数 | 不该降：延迟在涨 / 总数 | 延迟涨幅 p10 / p50 / p90 ms（该降） | 同上（不该降） |")
    print("|---|---|---|---|---|---|---|")
    for label, pattern in groups:
        runs = load(pattern, truth_bps)
        right, wrong = [], []
        for run in runs:
            for r in run.frames:
                if r["verdict"] != "容量" or r["span"] is None or r["span"] >= SMALL_SPAN_US or not r["before"]:
                    continue
                truth = run.truth(r["send"])
                rise = run.owd_rise(r["send"])
                if truth is None or rise is None:
                    continue
                (right if truth < DROP * r["before"] else wrong).append(rise)

        def spread(values):
            if not values:
                return "无"
            v = sorted(values)
            return " / ".join(f"{v[min(len(v) - 1, len(v) * p // 100)] / 1000:.0f}" for p in (10, 50, 90))

        print(
            f"| {label} | {len(runs)} | {len(right) + len(wrong)} | "
            f"{sum(v >= RISE_US for v in right)} / {len(right)} | {sum(v >= RISE_US for v in wrong)} / {len(wrong)} | "
            f"{spread(right)} | {spread(wrong)} |"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--before", help="改前的目录")
    parser.add_argument("--after", help="改后的目录")
    parser.add_argument("--list", action="store_true", help="再列出每一次多出来的冻结")
    parser.add_argument("--samples", action="append", default=[], metavar="组名=通配", help="表 3 的一组逐帧表")
    parser.add_argument("--truth-mbps", type=float, help="没有特征表的逐帧表用这个真实带宽")
    args = parser.parse_args()
    if bool(args.before) != bool(args.after):
        parser.error("--before 和 --after 要一起给")
    if not args.before and not args.samples:
        parser.error("要给 --before/--after 或 --samples")
    truth = args.truth_mbps * 1_000_000 if args.truth_mbps else None
    if args.before:
        freezes_report(args.before, args.after, args.list)
    if args.samples:
        if args.before:
            print()
        samples_report([tuple(s.split("=", 1)) for s in args.samples], truth)


if __name__ == "__main__":
    main()
