#!/usr/bin/env python3
"""量尺：从逐帧表看“小帧的到达跨度有多散、估计被它拉低了多少”，真实会话和仿真用同一个口径。

输入是 `pdsr_report --frames` 的逐帧表（真实会话），或 `sim_pdsr`、`tests/gate_replica.rs` 写出的同列的表（仿真）。
可以一次给多份：每份各出三张表，最后并排出一张汇总（第一份当基准，通常是实测）。

    python3 -I scripts/frame-dispersion.py --truth-mbps 20 --skip-s 2 实测.csv 仿真-1.csv 仿真-2.csv

三张表：
- 表 1：按帧大小分组，到达跨度（最后一个包到达 − 第一个包到达）的 p10/p50/p90，和“帧大小 ÷ 跨度”的中位；
- 表 2：码率控制当成“容量样本”的帧（`verdict` 是“容量”）：个数、其中小帧（不到 20 KB）占多少、按大小的分布；
- 表 3：容量估计（`link_bps`）低于真实链路 0.7 倍、0.5 倍的时间占比（每帧的估计算到下一帧为止），掉下去几次、每次多久。

加 `--gate` 再出表 4“闸门的指纹”，判断一条路上有没有按拍放行的闸门（2026-12-05 那种，见 `docs/research/V1-sendgate.md`）：
- 桶深：3 个包以内的帧和 4–5 个包的帧，到达时被拆开（跨度 ≥ 0.5 ms）的比例；
- 格子：被拆开的小帧最后一个包的到达时刻，对 2–20 ms 的各个周期算集中程度（Rayleigh R，15 秒一窗取中位），
  报最强的周期；没有闸门时所有周期都在 0.3 以下；
- 每拍放出多少：很快交完（5 ms 内）的大帧，（字节 − 3 个包）÷ 到达跨度有几个 10 ms。

只读文件、只打印，不改任何东西。
"""
import argparse
import cmath
import csv
import math

# 帧大小分组（字节下限、上限、名字）。不到 2 KB 的帧多数只有一两个包，没有跨度可言，不分组。
BINS = [
    (2_000, 5_000, "2-5KB"),
    (5_000, 10_000, "5-10KB"),
    (10_000, 20_000, "10-20KB"),
    (20_000, 50_000, "20-50KB"),
    (50_000, 100_000, "50-100KB"),
    (100_000, 200_000, "100-200KB"),
    (200_000, 10**12, "200KB+"),
]
# 小帧的线：不到它的帧到达跨度主要由发送侧的闸门决定，不反映链路容量。
SMALL = 20_000


def pct(values, p):
    """分位数（最近的那个样本）；没有样本是 NaN。"""
    if not values:
        return float("nan")
    values = sorted(values)
    return values[min(len(values) - 1, int(p * (len(values) - 1) / 100 + 0.5))]


def num(text):
    """空列是 None。"""
    return int(text) if text not in ("", None) else None


def load(path):
    with open(path, newline="", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def span_ms(row):
    first, last = num(row["first_arrival_us"]), num(row["last_arrival_us"])
    return None if first is None or last is None else (last - first) / 1000


def table1(rows):
    """每组：（名字，帧数，跨度 p10、p50、p90 毫秒，收包速率中位 Mbps）。跨度为 0 的（单包帧）不算。"""
    out = []
    for lo, hi, name in BINS:
        spans, rates = [], []
        for r in rows:
            size, span = num(r["bytes"]), span_ms(r)
            if size is None or span is None or span <= 0 or not lo <= size < hi:
                continue
            spans.append(span)
            rates.append(size * 8 / (span / 1000) / 1e6)
        out.append((name, len(spans), pct(spans, 10), pct(spans, 50), pct(spans, 90), pct(rates, 50)))
    return out


def table2(rows):
    """（容量样本数，其中小帧数，按大小的分布，收包速率中位 Mbps）。"""
    samples = [r for r in rows if r["verdict"] == "容量"]
    rates, dist, small = [], {name: 0 for _, _, name in BINS}, 0
    for r in samples:
        size, span = num(r["bytes"]), span_ms(r)
        if size is None:
            continue
        if size < SMALL:
            small += 1
        for lo, hi, name in BINS:
            if lo <= size < hi:
                dist[name] += 1
        if span and span > 0:
            rates.append(size * 8 / (span / 1000) / 1e6)
    return len(samples), small, dist, pct(rates, 50)


def table3(rows, truth_mbps, skip_s):
    """（总时长秒，{倍数: (时间占比, 掉下次数, 每次 p50 秒, p90 秒, 最长秒)}）。起步的 `skip_s` 秒不算。"""
    points = [(num(r["encoded_us"]), num(r["link_bps"])) for r in rows]
    points = sorted((t, v) for t, v in points if t is not None and v is not None)
    if points:
        start = points[0][0] + skip_s * 1e6
        points = [(t, v) for t, v in points if t >= start]
    total = points[-1][0] - points[0][0] if len(points) > 1 else 0
    result = {}
    for factor in (0.7, 0.5):
        line = truth_mbps * 1e6 * factor
        below, dips, since = 0, [], None
        for (t, v), (t_next, _) in zip(points, points[1:]):
            if v < line:
                below += t_next - t
                if since is None:
                    since = t
            elif since is not None:
                dips.append((t - since) / 1e6)
                since = None
        if since is not None:
            dips.append((points[-1][0] - since) / 1e6)
        share = below / total if total else float("nan")
        result[factor] = (share, len(dips), pct(dips, 50), pct(dips, 90), max(dips, default=0))
    return total / 1e6, result


# 一个包带多少字节的画面（数据报 1180 B）。
PACKET = 1180
# 到达跨度至少这么长算“被拆开”（毫秒）。
SPLIT_MS = 0.5


def lattice(times_us, period_us, window_us=15_000_000):
    """到达时刻对这个周期的集中程度：每 15 秒一窗算 Rayleigh R（至少 20 个点的窗才算），取各窗的中位。"""
    windows = {}
    for t in times_us:
        windows.setdefault(t // window_us, []).append(t)
    scores = []
    for points in windows.values():
        if len(points) < 20:
            continue
        total = sum(cmath.exp(2j * math.pi * (t % period_us) / period_us) for t in points)
        scores.append(abs(total) / len(points))
    return pct(scores, 50)


def table4(rows):
    """闸门的指纹，见文件头。"""
    few, more, last_arrivals, per_tick = [], [], [], []
    for r in rows:
        size, span = num(r["bytes"]), span_ms(r)
        if size is None or span is None:
            continue
        packets = -(-size // PACKET)
        if 2 <= packets <= 3:
            few.append(span >= SPLIT_MS)
        elif 4 <= packets <= 5:
            more.append(span >= SPLIT_MS)
        if packets >= 4 and size < SMALL and span >= SPLIT_MS:
            last_arrivals.append(num(r["last_arrival_us"]))
        sent_first, sent_last = num(r["first_send_us"]), num(r["last_send_us"])
        if size >= 60_000 and sent_first is not None and sent_last is not None and sent_last - sent_first <= 5_000:
            per_tick.append((size - 3 * PACKET) / (span / 10))
    share = lambda v: 100 * sum(v) / len(v) if v else float("nan")  # noqa: E731
    print("表 4 闸门的指纹")
    print(f"  拆开的比例：2–3 个包的帧 {share(few):.0f}%（{len(few)} 帧），4–5 个包的帧 {share(more):.0f}%（{len(more)} 帧）")
    periods = [p * 250 for p in range(8, 81)]  # 2–20 ms，每 0.25 ms 一档
    scores = sorted(((lattice(last_arrivals, p), p) for p in periods), reverse=True)
    scores = [(r, p) for r, p in scores if r == r]
    if scores:
        best = "，".join(f"{p / 1000:g} ms R={r:.2f}" for r, p in scores[:3])
        at10 = lattice(last_arrivals, 10_000)
        print(f"  格子（{len(last_arrivals)} 个拆开的小帧）：10 ms 的 R={at10:.2f}；最强的三个周期：{best}")
    else:
        print(f"  格子：拆开的小帧太少（{len(last_arrivals)} 个），算不了")
    print(
        f"  每拍放出：{len(per_tick)} 个大帧，p10/p50/p90 "
        f"{pct(per_tick, 10) / 1000:.1f} / {pct(per_tick, 50) / 1000:.1f} / {pct(per_tick, 90) / 1000:.1f} KB"
    )


def report(path, truth_mbps, skip_s, gate=False):
    """打印一份的三张表（`gate` 时加表 4），返回汇总用的数。"""
    rows = load(path)
    print(f"== {path}  帧 {len(rows)}  真实链路 {truth_mbps} Mbps")
    print("表 1 大小分组  帧数  跨度 ms p10/p50/p90  收包速率中位 Mbps")
    t1 = table1(rows)
    for name, n, p10, p50, p90, rate in t1:
        print(f"  {name:10s} {n:5d}  {p10:6.1f} {p50:6.1f} {p90:6.1f}  {rate:6.1f}")
    n, small, dist, rate = table2(rows)
    print(f"表 2 容量样本 {n} 个，不到 20 KB 的 {small} 个（{100 * small / max(n, 1):.0f}%），收包速率中位 {rate:.1f} Mbps")
    print("  大小分布 " + " ".join(f"{k}:{v}" for k, v in dist.items()))
    seconds, t3 = table3(rows, truth_mbps, skip_s)
    print(f"表 3 容量估计（跳过起步 {skip_s} 秒，共 {seconds:.0f} 秒）")
    for factor, (share, dips, p50, p90, longest) in t3.items():
        print(
            f"  低于 {factor} 倍链路（{truth_mbps * factor:.1f} Mbps）：时间占比 {100 * share:.1f}%，"
            f"掉下 {dips} 次，每次 p50 {p50:.2f} 秒、p90 {p90:.2f} 秒、最长 {longest:.1f} 秒"
        )
    if gate:
        table4(rows)
    small_p90 = {name: p90 for name, _, _, _, p90, _ in t1}
    return {
        "path": path,
        "frames": len(rows),
        "p90_5_10": small_p90["5-10KB"],
        "p90_10_20": small_p90["10-20KB"],
        "samples_per_min": n / (seconds / 60) if seconds else float("nan"),
        "small_share": small / max(n, 1),
        "below_07": t3[0.7][0],
        "below_05": t3[0.5][0],
    }


def main():
    ap = argparse.ArgumentParser(description="小帧到达跨度的离散和估计被拉低的程度（见文件头）")
    ap.add_argument("csv", nargs="+", help="逐帧表，可以多份；第一份当基准")
    ap.add_argument("--truth-mbps", type=float, required=True, help="这条路真实的容量（Mbps）")
    ap.add_argument("--skip-s", type=float, default=0.0, help="表 3 跳过起步的秒数")
    ap.add_argument("--gate", action="store_true", help="加表 4：闸门的指纹")
    args = ap.parse_args()
    summary = [report(path, args.truth_mbps, args.skip_s, args.gate) for path in args.csv]
    if len(summary) < 2:
        return
    print("== 汇总（第一行是基准）")
    print("  帧数  5-10KB跨度p90  10-20KB跨度p90  容量样本/分钟  其中小帧  估计<0.7倍  估计<0.5倍  文件")
    for s in summary:
        print(
            f"  {s['frames']:5d}  {s['p90_5_10']:10.1f} ms  {s['p90_10_20']:11.1f} ms  {s['samples_per_min']:10.0f}"
            f"  {100 * s['small_share']:7.0f}%  {100 * s['below_07']:9.1f}%  {100 * s['below_05']:9.1f}%  {s['path']}"
        )
    rest = summary[1:]

    def mean_se(key):
        """均值和标准误（样本标准差 ÷ √个数）；只有一份时标准误是 NaN。"""
        values = [s[key] for s in rest]
        mean = sum(values) / len(values)
        if len(values) < 2:
            return mean, float("nan")
        var = sum((v - mean) ** 2 for v in values) / (len(values) - 1)
        return mean, math.sqrt(var / len(values))

    p5, _ = mean_se("p90_5_10")
    p10, _ = mean_se("p90_10_20")
    small, _ = mean_se("small_share")
    b7, se7 = mean_se("below_07")
    b5, se5 = mean_se("below_05")
    print(
        f"  其余 {len(rest)} 份的均值：5-10KB 跨度 p90 {p5:.1f} ms，10-20KB {p10:.1f} ms，小帧占容量样本 {100 * small:.0f}%"
    )
    print(
        f"  估计低于 0.7 倍：均值 {100 * b7:.2f}% ± 标准误 {100 * se7:.2f}%（均值加两倍标准误 {100 * (b7 + 2 * se7):.2f}%）；"
        f"低于 0.5 倍：{100 * b5:.2f}% ± {100 * se5:.2f}%（{100 * (b5 + 2 * se5):.2f}%）"
    )

if __name__ == "__main__":
    main()
