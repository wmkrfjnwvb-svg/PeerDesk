#!/usr/bin/env python3
"""真实轨迹测量的抽样和改前改后汇总（配合 scripts/real-traces-run.sh）。

  real_traces.py sample <dev|holdout> [N]          按 kind×band 分层抽 N 通（默认 300），打印逗号分隔的编号
  real_traces.py report <改前.csv> <改后.csv> [--totals-only] [--lane 名字] [--manifest manifest.csv]

report 认两种 CSV：批量运行器 batch（一行一个会话）和 desktop_metrics（一行一个阶段，按世界合成会话；
画面等待没有扣传播时延，要用 --manifest 里的往返时延扣一半）。--totals-only 只打印按类汇总，不出任何逐场名字
（验证集用）。

达标（每个会话，三条同时满足）：最长等待 ≤ 1000 ms；每个停下阶段都在 500 ms 内变清晰（没有停下阶段的场不考这条）；
画面变化到显示的 P95 减去单程传播时延 < 100 ms（desktop_metrics 用各阶段 P95 里最大的，减往返的一半）。
任何一项缺数（没出过画面、运行出错）记“缺数”，不算达标也不当零。
"""
import argparse
import csv
import gzip
import hashlib
from pathlib import Path
from statistics import median
import sys

TRACES = Path(__file__).resolve().parents[1] / "crates/e2e/traces"


def table(path):
    with (gzip.open if str(path).endswith(".gz") else open)(path, "rt", encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def catalog_rows():
    for name in ("dev", "holdout"):
        yield from table(TRACES / f"mmsys24/{name}/cases.csv.gz")


def sample(split, n):
    """比例分配（每个非空格子至少 1 通），格内按编号的 SHA-256 排序取前几个。"""
    cells = {}
    for r in table(TRACES / f"mmsys24/{split}/cases.csv.gz"):
        cells.setdefault((r["kind"], r["band"]), []).append(r["case"])
    total = sum(map(len, cells.values()))
    quota = {k: max(1, n * len(v) // total) for k, v in cells.items()}
    rest = sorted(cells, key=lambda k: (-(n * len(cells[k]) / total % 1), k))
    i = 0
    while sum(quota.values()) < n:
        k = rest[i % len(rest)]
        quota[k] += quota[k] < len(cells[k])
        i += 1
    while sum(quota.values()) > n:
        quota[max(quota, key=lambda k: (quota[k], k))] -= 1
    picked = []
    for k, v in sorted(cells.items()):
        picked += sorted(v, key=lambda c: hashlib.sha256(c.encode()).hexdigest())[: quota[k]]
    return sorted(picked)


def ms_class(name):
    """微软轨迹按前 33 秒（总体和 144 场实际回放的长度）的时间加权值分类。"""
    path = TRACES / f"ms-full/{name}.csv"
    rows = [tuple(map(int, l.split(","))) for l in path.read_text().splitlines() if l[:1].isdigit()]
    rows = [r for r in rows if r[0] < 33000] or rows[:1]
    ends = [r[0] for r in rows[1:]] + [33000]
    dur = [e - r[0] for r, e in zip(rows, ends)]
    rate = sum(r[1] * d for r, d in zip(rows, dur)) / sum(dur)
    loss = sum(r[2] * d for r, d in zip(rows, dur)) / sum(dur) / 10
    if loss >= 1:
        return "ms 有丢包"
    return "ms <1M" if rate < 1e6 else "ms 1-4M" if rate < 4e6 else "ms ≥4M"


def mm_class(row):
    kind, band = row["kind"], row["band"]
    if kind == "stable":
        shape = "恒定"
    elif kind.startswith(("drop", "rise", "drift")):
        shape = "容量变化"
    elif kind == "outage":
        shape = "有断网"
    else:
        shape = "有丢包"
    low = ("lt100k", "100-250k", "250-500k")
    rate = "<500k" if band in low else "0.5-2M" if band in ("500k-1m", "1-2m") else "≥2M"
    return f"{shape} {rate}"


MM = {}


def net_class(name, lane):
    if lane:
        prefix = lane + " · "
    else:
        prefix = ""
    if name.startswith("a3/"):  # 总体的场景名是 a3/<轨迹>/<第几个>
        name = name.split("/")[1]
    if "ms24-" in name:
        if not MM:
            MM.update({r["case"]: mm_class(r) for r in catalog_rows()})
        case = name[name.index("ms24-"):][:10]
        return prefix + MM.get(case, "其他")
    if name.startswith("ms-"):
        return prefix + ms_class(name[:8])
    if name.startswith("ucc4g-"):
        return prefix + "4G " + name.split("-")[1]
    if name.startswith("5gophers-") and "walking" not in name and "driving" not in name:
        return prefix + ("4G 5Gophers 原地" if "-4g-" in name else "5G 原地毫米波")
    for head, label in (("lumos5g-", "5G Lumos "), ("5gophers-", "5G 5Gophers ")):
        if name.startswith(head):
            return prefix + label + ("walking" if "walking" in name else "driving")
    if name.startswith("starlink"):
        return prefix + "Starlink"
    return prefix + "其他"


def num(v):
    try:
        return float(v)
    except (TypeError, ValueError):
        return None


def batch_sessions(path):
    for r in table(path):
        s = dict(key=(r["name"], r["seed"]), name=r["name"], seed=r["seed"], error=r["error"])
        if not s["error"]:
            sharp = [x for x in r["sharp_ms"].split(";") if x]
            base = num(r["base_one_way_ms"]) or 0.0
            p50, p95 = num(r["picture_latency_p50_ms"]), num(r["picture_latency_p95_ms"])
            s.update(first=num(r["first_picture_ms"]), max_wait=num(r["max_wait_ms"]),
                     freezes=num(r["freezes"]), blur=num(r["blurry_ms"]),
                     kbps=num(r["sent_bytes"]) * 8 / num(r["sim_s"]) / 1000,
                     p50=None if p50 is None else p50 - base, p95=None if p95 is None else p95 - base,
                     sharp=[num(x) for x in sharp])
        yield s


def desktop_sessions(path, rtt):
    worlds = {}
    for r in table(path):
        worlds.setdefault((r["name"], r["seed"]), []).append(r)
    for key, phases in worlds.items():
        base = rtt.get(key[0], 0.0) / 2
        shown = [p for p in phases if int(p["frames_shown"] or 0)]
        s = dict(key=key, name=key[0], seed=key[1], error="")
        p50 = [num(p["capture_to_display_p50_ms"]) for p in shown]
        p95 = [num(p["capture_to_display_p95_ms"]) for p in shown]
        s.update(first=num(phases[0]["first_picture_ms"]),
                 max_wait=max((num(p["max_wait_ms"]) for p in shown), default=None),
                 freezes=sum(num(p["freezes"]) for p in phases),
                 blur=sum(num(p["blurry_ms"]) or 0 for p in phases),
                 kbps=sum(num(p["sent_datagram_bytes"]) for p in phases) * 8000
                 / sum(num(p["duration_us"]) for p in phases),
                 p50=median(p50) - base if p50 and None not in p50 else None,
                 p95=max(p95) - base if p95 and None not in p95 else None,
                 sharp=[num(p["sharp_ms"]) for p in phases if p["action"] == "idle"])
        if len(shown) != len(phases):
            s.update(max_wait=None, p95=None)  # 有阶段一帧都没显示
        yield s


def load(path, manifest):
    with open(path, encoding="utf-8") as f:
        head = f.readline()
    if "frames_shown" in head.split(","):
        rtt = {r["name"]: float(r["rtt_ms"]) for r in table(manifest)} if manifest else {}
        if not rtt:
            sys.exit("desktop_metrics 的 CSV 要给 --manifest")
        rows = desktop_sessions(path, rtt)
    else:
        rows = batch_sessions(path)
    return {s["key"]: s for s in rows}


def verdict(s):
    """达标 True，不达标 False，缺数 None。起步负载画面不变（最长等待 0、没有 P95），等待两条不考。"""
    if s["error"] or s["first"] is None or s["max_wait"] is None or s["p95"] is None and s["max_wait"] > 0:
        return None
    waits = s["p95"] is None or s["max_wait"] <= 1000 and s["p95"] < 100
    return waits and all(x is not None and x <= 500 for x in s["sharp"])


def clear(s):
    got = [x for x in s["sharp"] if x is not None]
    return median(got) if got else None


def never(s):
    return sum(x is None for x in s["sharp"])


# 名字，取值，越小越好
METRICS = [("首图 ms", lambda s: s["first"], True), ("变清晰 ms", clear, True),
           ("没变清晰的停下数", never, True), ("等待 p50 ms", lambda s: s["p50"], True),
           ("等待 p95 ms", lambda s: s["p95"], True), ("最长等待 ms", lambda s: s["max_wait"], True),
           ("冻结次数", lambda s: s["freezes"], True), ("发糊 ms", lambda s: s["blur"], True),
           ("码率 kbps", lambda s: s["kbps"], None)]


def pct95(values):
    v = sorted(values)
    return v[min(len(v) - 1, int(0.95 * len(v)))] if v else None


def f(x):
    return "—" if x is None else f"{x:.0f}" if abs(x) >= 20 else f"{x:.1f}"


def share(group):
    ok = [verdict(s) for s in group]
    return f"{100 * sum(v is True for v in ok) / len(ok):.0f}%", sum(v is None for v in ok)


def main():
    if sys.argv[1] == "sample":
        print(",".join(sample(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 300)))
        return
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["report"])
    ap.add_argument("old", type=Path)
    ap.add_argument("new", type=Path)
    ap.add_argument("--totals-only", action="store_true")
    ap.add_argument("--lane", default="")
    ap.add_argument("--manifest", type=Path)
    a = ap.parse_args()
    new = load(a.new, a.manifest)
    old = load(a.old, a.manifest) if a.old.exists() else {}
    keys = sorted(new)
    errors = [sum(bool(s["error"]) for s in x.values()) for x in (old, new)]
    print(f"会话 改前 {len(old)} / 改后 {len(new)}，运行出错 {errors[0]} / {errors[1]}，"
          f"只在一边的 {len(set(old) ^ set(new))}")
    groups = {}
    for k in keys:
        groups.setdefault(net_class(new[k]["name"], a.lane), []).append(k)
    if len(groups) > 1:
        groups["全部"] = keys
    print("\n达标比例（缺数计在分母里，不算达标）\n")
    print("| 网络类 | 场 | 达标 改前 | 达标 改后 | 缺数 改前/改后 | 冻结>1s 改后 | 清晰超 0.5s 改后 | p95 超 100 改后 |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|")
    for g, ks in groups.items():
        n = [new[k] for k in ks]
        o = [old[k] for k in ks if k in old]
        os_, om = share(o) if o else ("—", 0)
        ns, nm = share(n)
        ran = [s for s in n if not s["error"]]
        slow = sum(s["max_wait"] is not None and s["max_wait"] > 1000 for s in ran)
        blur = sum(any(x is None or x > 500 for x in s["sharp"]) for s in ran)
        late = sum(s["p95"] is not None and s["p95"] >= 100 for s in ran)
        print(f"| {g} | {len(ks)} | {os_} | {ns} | {om}/{nm} | {slow} | {blur} | {late} |")
    print("\n每类：改前 → 改后（中位 / p95），括号是零容差下 变好/变差 的场数\n")
    print("| 网络类 | " + " | ".join(m[0] for m in METRICS) + " |")
    print("|---|" + "---|" * len(METRICS))
    for g, ks in groups.items():
        cells = []
        for _, get, lower in METRICS:
            both = [k for k in ks if not new[k]["error"] and (not old or k in old and not old[k]["error"])]
            n = [get(new[k]) for k in both]
            o = [get(old[k]) for k in both] if old else []
            nv, ov = [x for x in n if x is not None], [x for x in o if x is not None]
            text = f"{f(median(nv) if nv else None)}/{f(pct95(nv))}"
            if old:
                text = f"{f(median(ov) if ov else None)}/{f(pct95(ov))} → {text}"
                if lower is not None:
                    pairs = [(x, y) for x, y in zip(o, n) if x is not None or y is not None]
                    better = sum(x is None or y is not None and y < x - 1e-9 for x, y in pairs)
                    worse = sum(y is None or x is not None and y > x + 1e-9 for x, y in pairs)
                    text += f" ({better}/{worse})"
            cells.append(text)
        print(f"| {g} | " + " | ".join(cells) + " |")
    if old:
        flips = [(verdict(old[k]), verdict(new[k])) for k in keys if k in old]
        print(f"\n达标翻转：改前达标改后不达标 {sum(x is True and y is not True for x, y in flips)}，"
              f"反过来 {sum(x is not True and y is True for x, y in flips)}")
    if a.totals_only:
        return

    def line(k):
        s, o = new[k], old.get(k)
        def pair(get):
            return (f"{f(get(o))}→" if o and not o["error"] else "") + f(get(s))
        return (f"| {s['name']} s{s['seed']} | {pair(lambda x: x['max_wait'])} | {pair(lambda x: x['p95'])} | "
                f"{pair(lambda x: x['freezes'])} | {pair(clear)} | {pair(never)} | {pair(lambda x: x['blur'])} |")

    head = "| 场 | 最长等待 | 等待 p95 | 冻结 | 变清晰 | 没变清晰 | 发糊 |\n|---|---|---|---|---|---|---|"
    ran = [k for k in keys if not new[k]["error"] and new[k]["max_wait"] is not None]
    if ran and not any(new[k]["max_wait"] for k in ran):
        # 起步负载：没有画面变化，按没变清晰、变清晰用时、首图排
        order = sorted(ran, key=lambda k: (never(new[k]), clear(new[k]) or 0, new[k]["first"] or 1e9), reverse=True)
        print("\n改后最差的 10 场（起步负载：按没变清晰、变清晰用时、首图）\n\n| 场 | 首图 | 变清晰 | 没变清晰 | 发糊 |\n|---|---|---|---|---|")
        for k in order[:10]:
            s, o = new[k], old.get(k)
            cells = [(f"{f(get(o))}→" if o else "") + f(get(s)) for get in (lambda x: x["first"], clear, never, lambda x: x["blur"])]
            print(f"| {s['name'][:10]} | " + " | ".join(cells) + " |")
        return
    if old:
        diff = [(new[k]["max_wait"] - old[k]["max_wait"], k) for k in ran
                if k in old and not old[k]["error"] and old[k]["max_wait"] is not None]
        print("\n退步最大的 10 场（按最长等待增加）\n\n" + head)
        for d, k in sorted(diff, reverse=True)[:10]:
            if d > 0:
                print(line(k))
    print("\n改后最差的 10 场（按最长等待）\n\n" + head)
    for k in sorted(ran, key=lambda k: -new[k]["max_wait"])[:10]:
        print(line(k))
    gone = [k for k in keys if new[k]["error"] or new[k]["max_wait"] is None or new[k]["first"] is None]
    if gone:
        print("\n缺数的场：" + "；".join(f"{new[k]['name']} s{new[k]['seed']} {new[k]['error']}" for k in gone[:30]))


if __name__ == "__main__":
    main()
