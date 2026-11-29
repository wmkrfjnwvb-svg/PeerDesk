#!/usr/bin/env python3
"""A3-5：用微软挑战赛 Azure 上的大数据集核对我们的网络类型有没有漏掉的范围（a3-plan 第 5 节，只在本地跑）。

!!! 许可：这两份数据只有免责声明、没写授权（见 scripts/fetch-ms-azure.py 的说明）。只在本地用：
!!! 数据、片段、从数据算出的汇总统计都不进仓库（a3-plan 第 5 节）。这个脚本的输出默认写到仓库之外。
!!! 仓库里只记“我们的类型漏了哪类形状”这种定性结论，补的是我们自己的类型参数和合成轨迹。

用法：
  python3 -I scripts/a3-azure-coverage.py fetch [--per-chunk N] [--dataset emulated|testbed]   按固定间隔取样，下载进缓存
  python3 -I scripts/a3-azure-coverage.py report [--dataset emulated] [--out <仓库外的文件>]     归类、和我们的类型比
缓存目录同 fetch-ms-azure.py（默认 ~/.cache/peerdesk/ms-azure/）。

每通算：时长；容量的 p5 / p50 / p95（Mbps）；变化程度（容量的变异系数、相邻两步最大的跳变倍数）；
低于 1 Mbps 的时间比例；丢包均值和“有丢包的步”的比例。按形状归类：
- 固定：变异系数 < 0.1；再按中位分固定低（< 2 Mbps）、固定中（2–20）、固定高（≥ 20）；
- 变化：变异系数 ≥ 0.1；其中最大跳变 ≥ 4 倍的算“阶跃”；
- 突发丢包：有丢包的步 ≥ 1%，且平均丢包 ≥ 1%；
- 限速：p95 和 p50 差不到 5%、而且整通都在一个整数 Mbps 附近（按 0.1 Mbps 取整后只有一个值）。
然后和我们各类型抽样的范围比（数字取自 crates/e2e/src/nettype.rs 的注释，手抄在下面 OURS 里，改了那边要同步）。

测试床集（testbed）没有真实容量，只有接收端的观测向量（`observations`，每步 150 维）。定义按挑战赛网站的数据页
（https://www.microsoft.com/en-us/research/academic-program/bandwidth-estimation-challenge/data/，2026-11-29 读）：
15 个量 × 10 个窗（5 个 60 ms 的短窗、5 个 600 ms 的长窗）；第 f 个量（从 1 起）占下标 (f−1)·10 到 f·10−1，
前 5 个是短窗、后 5 个是长窗。窗在块里的先后原文没写，从数据看：第 t 步的第 k 个短窗等于第 t+1 步的第 k+1 个
的有 24%，反过来的 0.1%，所以下标 0 是最新的窗。这里用最新的长窗：
- 接收速率（第 1 个量，bps，下标 5）：容量的**下界**（通话可能没用满链路）；
- 丢包比例（第 11 个量，下标 105）；排队延迟（第 4 个量，ms，下标 35）；最小延迟（第 6 个量，ms，下标 55）；
  包间隔的标准差（第 10 个量，ms，下标 95）。
"""
import argparse
import json
import math
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CACHE = Path(os.environ.get("PEERDESK_MS_AZURE_CACHE", "~/.cache/peerdesk/ms-azure")).expanduser()
CHUNKS = {"emulated": 3, "testbed": 5}

# 我们的类型：画面方向瓶颈容量的范围（Mbps），出处见 nettype.rs
OURS = {
    "fiber 上行": (20, 1000),
    "wifi-cable 上行": (4, 20),
    "wifi-dsl 上行": (1, 5),
    "cellular 上行（合成，均值的 0.3–1.7 倍）": (5 / 4 * 0.3, 50 / 2 * 1.7),
    "starlink 上行": (5, 20),
    "hotel 限速": (2, 20),
    "wifi 局域网": (10, 300),
    "微软 24 通（仓库）": (0.1, 10),
    "UCC 4G 下行（仓库）": (0, 173),
}


def run(args, tries=4):
    """调 fetch-ms-azure.py；网络断了（代理重置连接）按 5、10、20 秒退避重试，最后一次还失败就报原因。"""
    import time

    for i in range(tries):
        r = subprocess.run([sys.executable, "-I", str(HERE / "fetch-ms-azure.py"), *args], capture_output=True, text=True)
        if r.returncode == 0:
            return r.stdout
        if i + 1 < tries:
            time.sleep(5 * 2**i)
    raise SystemExit(f"fetch-ms-azure.py {' '.join(args)} 失败（重试 {tries} 次）：{r.stderr.strip() or r.stdout.strip()}")


def fetch(dataset, per_chunk):
    for n in range(CHUNKS[dataset]):
        listing = run(["list", dataset, str(n), "--limit", "100000"])
        names = [line.split()[-1] for line in listing.splitlines() if line.strip().endswith(".json")]
        step = max(1, len(names) // per_chunk)
        picked = sorted(names)[::step][:per_chunk]
        for i in range(0, len(picked), 10):
            run(["get", dataset, str(n), *picked[i : i + 10], "--max-mb", "30"])
        print(f"{dataset} chunk {n}：{len(picked)} 通", file=sys.stderr)


def stats(d):
    cap = [x for x in d.get("true_capacity", []) if isinstance(x, (int, float)) and x == x]
    loss = [x for x in d.get("true_loss_rate", []) if isinstance(x, (int, float)) and x == x]
    if not cap:
        return None
    mb = sorted(c / 1e6 for c in cap)
    q = lambda p: mb[min(len(mb) - 1, int(p * (len(mb) - 1)))]
    mean = sum(mb) / len(mb)
    sd = math.sqrt(sum((x - mean) ** 2 for x in mb) / len(mb))
    seq = [c / 1e6 for c in cap]
    jump = max((max(a, b) / max(min(a, b), 1e-3) for a, b in zip(seq, seq[1:])), default=1.0)
    lossy = sum(1 for x in loss if x > 0) / max(1, len(loss))
    loss_mean = sum(loss) / max(1, len(loss))
    return {
        "secs": len(cap) * 0.06,
        "p5": q(0.05),
        "p50": q(0.5),
        "p95": q(0.95),
        "cv": sd / max(mean, 1e-9),
        "jump": jump,
        "below1": sum(1 for x in mb if x < 1) / len(mb),
        "lossy": lossy,
        "loss_mean": loss_mean,
        "levels": len(set(round(x, 1) for x in mb)),
    }


def shape(s):
    out = []
    if s["cv"] < 0.1:
        out.append("固定低" if s["p50"] < 2 else ("固定中" if s["p50"] < 20 else "固定高"))
    else:
        out.append("阶跃" if s["jump"] >= 4 else "变化")
    if s["lossy"] >= 0.01 and s["loss_mean"] >= 1:
        out.append("突发丢包")
    if s["levels"] == 1:
        out.append("限速")
    return out


IDX = {"rate": 5, "queue": 35, "min_delay": 55, "jitter": 95, "loss": 105}


def testbed_stats(d):
    obs = d.get("observations") or []
    rows = [o for o in obs if isinstance(o, list) and len(o) == 150]
    if len(rows) < 100:
        return None
    col = lambda k: sorted(r[IDX[k]] for r in rows if r[IDX[k]] == r[IDX[k]])
    q = lambda v, p: v[min(len(v) - 1, int(p * (len(v) - 1)))] if v else float("nan")
    rate, loss = col("rate"), col("loss")
    return {
        "secs": len(rows) * 0.06,
        "rate_p50": q(rate, 0.5) / 1e6,
        "rate_p95": q(rate, 0.95) / 1e6,
        "loss_mean": 100 * sum(loss) / max(1, len(loss)),
        "loss5": sum(1 for x in loss if x > 0.05) / max(1, len(loss)),
        "queue_p95": q(col("queue"), 0.95),
        "min_delay": q(col("min_delay"), 0.5),
        "jitter_p95": q(col("jitter"), 0.95),
    }


def report_testbed(out):
    files = sorted(CACHE.glob("testbed_chunk_*/*.json"))
    rows = []
    for f in files:
        try:
            s = testbed_stats(json.loads(f.read_text()))
        except (json.JSONDecodeError, OSError):
            continue
        if s:
            rows.append((f.name, s))
    qq = lambda v, p: v[min(len(v) - 1, int(p * (len(v) - 1)))] if v else float("nan")
    dist = lambda k: sorted(s[k] for _, s in rows)
    fmt = lambda k, scale=1: " / ".join(f"{qq(dist(k), p) * scale:.2f}" for p in (0.05, 0.25, 0.5, 0.75, 0.95))
    lines = [f"# A3-5 本地核对（testbed，{len(rows)} 通，真实网络上的通话）——只在本地，不进仓库\n",
             "每项给各通之间的 p5 / p25 / p50 / p75 / p95。",
             f"- 会话长度（秒）：{fmt('secs')}",
             f"- 接收速率中位（Mbps，容量下界）：{fmt('rate_p50')}",
             f"- 接收速率 95% 分位（Mbps）：{fmt('rate_p95')}",
             f"- 平均丢包（%）：{fmt('loss_mean')}",
             f"- 丢包 > 5% 的步的比例（%）：{fmt('loss5', 100)}",
             f"- 排队延迟 95% 分位（ms）：{fmt('queue_p95')}",
             f"- 最小延迟中位（ms）：{fmt('min_delay')}",
             f"- 包间隔标准差 95% 分位（ms）：{fmt('jitter_p95')}",
             ""]
    low = [n for n, s in rows if s["rate_p95"] < 0.4]
    lossy = [n for n, s in rows if s["loss_mean"] >= 5]
    lines.append(f"- 接收速率 95% 分位都不到 0.4 Mbps 的：{len(low)} 通（下界，不一定是链路这么窄）")
    lines.append(f"- 平均丢包 ≥ 5% 的：{len(lossy)} 通")
    lines.append(f"- 排队延迟 95% 分位 > 200 ms 的：{sum(1 for _, s in rows if s['queue_p95'] > 200)} 通")
    text = "\n".join(lines) + "\n"
    if out:
        Path(out).write_text(text)
    print(text)


def report(dataset, out):
    if dataset == "testbed":
        report_testbed(out)
        return
    files = sorted(CACHE.glob(f"{dataset}_chunk_*/*.json"))
    rows = []
    for f in files:
        try:
            s = stats(json.loads(f.read_text()))
        except (json.JSONDecodeError, OSError):
            continue
        if s:
            rows.append((f.name, s, shape(s)))
    lines = [f"# A3-5 本地核对（{dataset}，{len(rows)} 通）——只在本地，不进仓库\n"]
    from collections import Counter

    c = Counter(tag for _, _, tags in rows for tag in tags)
    lines.append("形状：" + "，".join(f"{k} {v}" for k, v in c.most_common()))
    p50 = sorted(s["p50"] for _, s, _ in rows)
    qq = lambda v, p: v[min(len(v) - 1, int(p * (len(v) - 1)))] if v else float("nan")
    lines.append(f"\n各通容量中位的分布（Mbps）：p5 {qq(p50, .05):.2f} / p25 {qq(p50, .25):.2f} / p50 {qq(p50, .5):.2f} / p75 {qq(p50, .75):.2f} / p95 {qq(p50, .95):.2f}")
    b1 = sorted(s["below1"] for _, s, _ in rows)
    lines.append(f"低于 1 Mbps 的时间比例：中位 {qq(b1, .5) * 100:.1f}%，p90 {qq(b1, .9) * 100:.1f}%")
    lm = sorted(s["loss_mean"] for _, s, _ in rows)
    lines.append(f"平均丢包（%）：中位 {qq(lm, .5):.2f}，p90 {qq(lm, .9):.2f}，最大 {lm[-1] if lm else 0:.2f}")
    jp = sorted(s["jump"] for _, s, _ in rows)
    lines.append(f"相邻两步最大跳变倍数：中位 {qq(jp, .5):.1f}，p90 {qq(jp, .9):.1f}")
    lines.append("\n## 和我们的类型比：每类的容量范围里落进了多少通（按各通的容量中位）\n")
    for name, (lo, hi) in OURS.items():
        k = sum(1 for _, s, _ in rows if lo <= s["p50"] <= hi)
        lines.append(f"- {name} {lo:g}–{hi:g} Mbps：{k} 通")
    covered = lambda s: any(lo <= s["p50"] <= hi for n, (lo, hi) in OURS.items() if "仓库" not in n)
    miss = [(n, s) for n, s, _ in rows if not covered(s)]
    lines.append(f"\n**网络类型（不算轨迹成员）覆盖不到的**：{len(miss)} 通（容量中位在所有类型的范围之外）")
    for n, s in miss[:20]:
        lines.append(f"  - {n}：中位 {s['p50']:.2f} Mbps，p5 {s['p5']:.2f}，变异系数 {s['cv']:.2f}，丢包 {s['loss_mean']:.2f}%")
    text = "\n".join(lines) + "\n"
    if out:
        Path(out).write_text(text)
    print(text)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["fetch", "report"])
    ap.add_argument("--dataset", default="emulated", choices=list(CHUNKS))
    ap.add_argument("--per-chunk", type=int, default=50)
    ap.add_argument("--out")
    a = ap.parse_args()
    if a.out and Path(a.out).resolve().is_relative_to(HERE.parent):
        raise SystemExit("报告不能写进仓库（数据没有授权，汇总统计也不进仓库）")
    if a.cmd == "fetch":
        fetch(a.dataset, a.per_chunk)
    else:
        report(a.dataset, a.out)


if __name__ == "__main__":
    main()
