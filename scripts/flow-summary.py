#!/usr/bin/env python3
"""flow-lab 的汇总：一次运行一行（JSON），所有运行一张表。

  flow-summary.py run <运行目录>        读 link.json、meta.json 和各控制端的输出，打印一行 JSON
  flow-summary.py table <rows.jsonl>     按网络和场景汇总成表（多次运行给均值和标准差），打印 Markdown

指标的定义（和 docs/research/F4-flow-control.md 的“验收”对应）：
- 文件吞吐：文件连接开始 5 秒后到结束（或画面打开前）的应用层字节速率（控制端 `--get` 的进度行），占链路速率 C 的比例；
  同时给出线上的利用率（开始 3 秒后，瓶颈送达的 IP 字节，含重传）。
- 排队 p95：同一时段里所有经过瓶颈（被控端 → 控制端方向）的包的排队时间的 p95；画面包单独再算一个。
- 输入延迟：控制端 `--type-every` 每 100 ms 打一个字母，被控端注入 Xvfb 里的 xterm，“操作到画面”（帧上带输入序号，
  见 peerdesk_core::reaction）的中位、p95、最大；超过 200 ms 的算一次卡顿（和 e2e 的 FREEZE_US 一样：
  画面变了到显示出来等了多久），没等到画面的另算。最长停顿是控制端两次显示新画面之间最长隔了多久。
- 终端回显：`--terminal-echo` 每 200 ms 打一个字母，收到回显的中位、p95、最大。
- 再分配：画面连接第一个包到最后一个包是“画面开着”。文件的速率按 500 ms 滑动平均；开画面后多久降到 0.25 C 以下、
  关画面后多久回到 0.85 C 以上（毫秒）；`null` 表示这次运行里没做到。
"""
import json
import math
import os
import re
import statistics
import sys

BIN = 0.1


def nums(line):
    return [float(x) for x in re.findall(r"\d+(?:\.\d+)?", line)]


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def line_of(text, head):
    for line in text.splitlines():
        if line.startswith(head):
            return line
    return None


def spread(line):
    """“N 次，中位 X ms，p95 Y ms，最大 Z ms，超过 200 ms 的 K 次，没等到 U 次” → 字典。"""
    if line is None or "没有" in line:
        return None
    v = nums(line)
    # 数字依次是：次数、中位、95、p95、最大、200、超过的次数、没等到的次数
    return {"n": int(v[0]), "p50": v[1], "p95": v[3], "max": v[4], "slow": int(v[6]), "lost": int(v[7])}


def percentile(hist, pct):
    """直方图（[(值, 次数)]）的最近秩百分位。"""
    total = sum(n for _, n in hist)
    if total == 0:
        return None
    rank = math.ceil(total * pct / 100)
    seen = 0
    for v, n in sorted(hist):
        seen += n
        if seen >= rank:
            return v
    return None


class Series:
    """一条连接一个方向的每格数据。"""

    def __init__(self, d):
        d = d or {"bins": [], "bytes": [], "pkts": [], "drops": [], "queue_ms": []}
        self.bytes = dict(zip(d["bins"], d["bytes"]))
        self.drops = dict(zip(d["bins"], d["drops"]))
        self.queue = {b: q for b, q in zip(d["bins"], d["queue_ms"])}
        active = [b for b, n in zip(d["bins"], d["pkts"]) if n] + [b for b, q in self.queue.items() if q]
        self.first = min(active) if active else None
        self.last = max(active) if active else None

    def rate_bps(self, a, b):
        """[a, b) 格的平均速率。"""
        if b <= a:
            return None
        return sum(self.bytes.get(i, 0) for i in range(a, b)) * 8 / ((b - a) * BIN)

    def queue_hist(self, a, b):
        h = {}
        for i in range(a, b):
            for v, n in self.queue.get(i, []):
                h[v] = h.get(v, 0) + n
        return list(h.items())

    def drop_count(self, a, b):
        return sum(self.drops.get(i, 0) for i in range(a, b))


def merge(*hists):
    h = {}
    for hist in hists:
        for v, n in hist:
            h[v] = h.get(v, 0) + n
    return list(h.items())


def goodput(file_log, start_s, end_s):
    """`--get` 的进度行（毫秒、字节）在 [start_s, end_s] 里的应用层速率（比特每秒）。"""
    pts = []
    for line in file_log.splitlines():
        if line.startswith("进度"):
            v = nums(line)
            pts.append((v[0] / 1000, v[1]))
    pts = [p for p in pts if start_s <= p[0] <= end_s]
    if len(pts) < 2:
        return None
    (t1, b1), (t2, b2) = pts[0], pts[-1]
    return (b2 - b1) * 8 / (t2 - t1) if t2 > t1 else None


def run(path):
    meta = json.loads(read(os.path.join(path, "meta.json")) or "{}")
    row = dict(meta)
    errors = []
    for who in ("pic", "term", "file"):
        text = read(os.path.join(path, f"{who}.log"))
        code = meta.get("exit", {}).get(who)
        if code not in (None, 0):
            err = line_of(text, "错误") or f"退出码 {code}"
            errors.append(f"{who}: {err}")
    link_text = read(os.path.join(path, "link.json"))
    if not link_text:
        row["errors"] = errors + ["没有 link.json"]
        return row
    link = json.loads(link_text)
    c = link["rate_mbps"] * 1e6
    down = {n: Series(link["down"].get(n)) for n in ("pic", "term", "file")}
    case = meta.get("case")

    # 链路本身可信吗：本程序晚到的 p99、各端口接收缓冲溢出
    late = merge(link["late_tenth_ms"]["down"], link["late_tenth_ms"]["up"])
    row["link_late_p99_ms"] = (percentile(late, 99) or 0) / 10
    row["udp_overflow"] = sum(link.get("udp_drops", {}).values())

    f = down["file"]
    p = down["pic"]
    file_log = read(os.path.join(path, "file.log"))
    if f.first is not None:
        # 文件的稳态：开始 3 秒后；画面打开时只算画面打开前
        a = f.first + 30
        b = f.last
        if case == "switch" and p.first is not None:
            b = min(b, p.first)
        if b > a:
            row["file_util"] = round(f.rate_bps(a, b) / c, 3)
            # 应用层的吞吐从第 5 秒算：开头丢包多时，乱序重组缓冲（最多一个流窗口 1.25 MB）里积压的数据
            # 会在 3–5 秒集中交给应用，从第 3 秒算在 10 Mbps 上能多算出 10%（量到过 1.02 C）。
            gp = goodput(file_log, (a + 20 - f.first) * BIN, (b - f.first) * BIN)
            row["file_goodput"] = round(gp / c, 3) if gp else None
            q = merge(*(down[n].queue_hist(a, b) for n in down))
            row["queue_p95_ms"] = percentile(q, 95)
            row["queue_p50_ms"] = percentile(q, 50)
            row["drops_down"] = sum(down[n].drop_count(a, b) for n in down)
    if p.first is not None:
        # 画面开着的时段（第一秒是握手和第一个关键帧，不算）
        a, b = p.first + 10, p.last
        if b > a:
            row["pic_mbps"] = round(p.rate_bps(a, b) / 1e6, 2)
            # 画面的峰值（100 ms 一格里最多的一格）：桌面大部分时间静止、突然爆发，峰值和均值差很多
            row["pic_peak_mbps"] = round(max(p.rate_bps(i, i + 1) for i in range(a, b)) / 1e6, 1)
            row["pic_queue_p95_ms"] = percentile(p.queue_hist(a, b), 95)
            if f.first is not None and case != "switch":
                fb = min(b, f.last)
                if fb > a:
                    row["file_util_with_pic"] = round(f.rate_bps(a, fb) / c, 3)
    if case == "switch" and f.first is not None and p.first is not None:
        avg = lambda i: f.rate_bps(i - 4, i + 1)  # noqa: E731
        on, off = p.first, p.last
        row["file_util_with_pic"] = round(f.rate_bps(on + 10, off) / c, 3) if off > on + 10 else None
        opened = next((i for i in range(on, off + 1) if avg(i) <= 0.25 * c), None)
        closed = next((i for i in range(off, f.last + 1) if avg(i) >= 0.85 * c), None)
        row["realloc_open_ms"] = round((opened + 1 - on) * BIN * 1000) if opened is not None else "没做到"
        row["realloc_close_ms"] = round((closed + 1 - off) * BIN * 1000) if closed is not None else "没做到"

    pic = read(os.path.join(path, "pic.log"))
    if pic:
        row["input"] = spread(line_of(pic, "操作到画面"))
        gap = line_of(pic, "最长停顿")
        row["max_gap_ms"] = nums(gap)[0] if gap else None
    term = read(os.path.join(path, "term.log"))
    if term:
        row["echo"] = spread(line_of(term, "终端回显"))
    if errors:
        row["errors"] = errors
    return row


def mean_sd(values):
    values = [v for v in values if v is not None]
    if not values:
        return None
    if len(values) == 1:
        return f"{values[0]:g}"
    return f"{statistics.mean(values):.3g}±{statistics.stdev(values):.2g}"


COLUMNS = [
    ("文件/C", lambda r: r.get("file_goodput")),
    ("线上/C", lambda r: r.get("file_util")),
    ("排队p95", lambda r: r.get("queue_p95_ms")),
    ("丢包", lambda r: r.get("drops_down")),
    ("开画面时文件/C", lambda r: r.get("file_util_with_pic")),
    ("画面Mbps", lambda r: r.get("pic_mbps")),
    ("画面峰值Mbps", lambda r: r.get("pic_peak_mbps")),
    ("画面排队p95", lambda r: r.get("pic_queue_p95_ms")),
    ("输入p50", lambda r: (r.get("input") or {}).get("p50")),
    ("输入p95", lambda r: (r.get("input") or {}).get("p95")),
    ("操作次数", lambda r: (r.get("input") or {}).get("n")),
    ("卡顿>200ms", lambda r: (r.get("input") or {}).get("slow")),
    ("最长等待", lambda r: (r.get("input") or {}).get("max")),
    ("没等到", lambda r: (r.get("input") or {}).get("lost")),
    ("最长停顿", lambda r: r.get("max_gap_ms")),
    ("回显p50", lambda r: (r.get("echo") or {}).get("p50")),
    ("回显p95", lambda r: (r.get("echo") or {}).get("p95")),
    ("开画面再分配ms", lambda r: r.get("realloc_open_ms")),
    ("关画面再分配ms", lambda r: r.get("realloc_close_ms")),
    ("链路晚到p99", lambda r: r.get("link_late_p99_ms")),
]


def table(path):
    rows = [json.loads(line) for line in read(path).splitlines() if line.strip()]
    # 没有 meta.json 的运行（中途被打断）没有网络和场景，不进表
    rows = [r for r in rows if "rate" in r]
    groups = {}
    for r in rows:
        groups.setdefault((r["rate"], r["rtt"], r["case"]), []).append(r)
    out = ["| 网络 | 场景 | 次数 | " + " | ".join(c for c, _ in COLUMNS) + " | 出错 |",
           "|" + "---|" * (len(COLUMNS) + 4)]
    for (rate, rtt, case), rs in sorted(groups.items(), key=lambda kv: (float(kv[0][0]), float(kv[0][1]), kv[0][2])):
        cells = []
        for _, get in COLUMNS:
            vals = [get(r) for r in rs]
            numeric = [v for v in vals if isinstance(v, (int, float)) and not isinstance(v, bool)]
            failed = sum(1 for v in vals if v == "没做到")
            cell = mean_sd(numeric) or ""
            if failed:
                cell = f"{cell}（{failed}/{len(rs)} 次没做到）" if cell else f"没做到（{failed}/{len(rs)}）"
            cells.append(cell)
        errs = sum(1 for r in rs if r.get("errors"))
        out.append(f"| {rate}M/{rtt}ms | {case} | {len(rs)} | " + " | ".join(cells) + f" | {errs or ''} |")
    print("\n".join(out))


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "run":
        print(json.dumps(run(sys.argv[2]), ensure_ascii=False))
    elif len(sys.argv) == 3 and sys.argv[1] == "table":
        table(sys.argv[2])
    else:
        sys.exit(__doc__)
