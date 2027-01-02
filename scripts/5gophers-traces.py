#!/usr/bin/env python3
"""5Gophers 1.0（Narayanan 等，WWW'20，doi:10.1145/3366423.3380169，CC BY 4.0）→ 仓库里的 5G 轨迹子集。

用法：scripts/5gophers-traces.py <解开的 5Gophers-v1.0 目录> <输出目录>
（解开：tar -xJf docs/research/data/5gophers/5gophers-v1.0.tar.xz -C <空目录>）
加 --all：默认那些文件之外，再转出其余的时间序列（见 extras()），默认文件的名字和内容不变。

做了什么（改动写进每个文件的头注释，CC BY 4.0 要求注明修改）：
- All-Carriers/03-User-Mobility/car-driving-trace-1/2：三家运营商同时开车测的每秒下行吞吐（8 条 TCP 的合计），
  每家每条一个文件，只留（秒，下行 kbps）；秒按原文的 seq_num（有跳号：缺的秒沿用上一秒）；
  **末尾一直低于 0.1 Mbps 到文件结束的一段去掉**：只有一家这样、另两家照常有数，和这家的测量停了分不开
  （T-Mobile 两条：第 2 条从第 34 秒起是 0 和几个 1–5 kbps，第 1 条从第 109 秒起是 0），中间的 0 照样留着（当断网）；
- All-Carriers/03-User-Mobility/walking-trace：步行的每秒下行吞吐，留（秒，下行 kbps，这一秒在不在 5G，这一秒有没有切换）；
  原文的 seq_num 从 1 起，这里从 0 起；缺的秒沿用上一秒；
- mmWave-only/04-Ping-Traces：只取 5G 到第一跳（First-Hop）的 10 条，留（第几个，往返微秒）。
"""

import csv
import glob
import os
import sys

CARRIERS = (("sprint", "Sprint"), ("tmobile", "TMobile"), ("verizon", "Verizon"))
CITE = "5Gophers 1.0（Narayanan 等，WWW'20，doi:10.1145/3366423.3380169，CC BY 4.0）"


def kbps(mbps):
    return round(float(mbps) * 1000)


def load(path):
    with open(path, newline="") as f:
        return list(csv.DictReader(f))


def groups(rows, *keys):
    out = {}
    for r in rows:
        out.setdefault(tuple(r[k] for k in keys), []).append(r)
    return out


def per_second(rows, value):
    """按 seq_num 排成每秒一个值：第一个样本记作第 0 秒，缺的秒沿用上一秒。"""
    by = {}
    first = min(int(r["seq_num"]) for r in rows)
    for r in rows:
        by.setdefault(int(r["seq_num"]) - first, value(r))
    out, last = [], None
    for s in range(max(by) + 1):
        last = by.get(s, last)
        out.append(last)
    return out


def series_file(dst, name, title, header, lines):
    with open(os.path.join(dst, name), "w") as f:
        f.write(f"# {CITE}，{title}\n# 已修改：{header}；转换：scripts/5gophers-traces.py\n")
        for line in lines:
            f.write(line + "\n")
    print(name, len(lines) - 1)


def throughput(dst, name, title, rows):
    values = per_second(rows, lambda r: kbps(r["throughput_mbps"]))
    series_file(
        dst, name, f"{title}，{len(values)} 秒",
        "只留每秒的下行吞吐（kbit/s）；秒从 0 起（按 seq_num），缺的秒沿用上一秒",
        ["# 秒,下行kbps"] + [f"{s},{v}" for s, v in enumerate(values)],
    )


def ping(dst, name, title, rows, order):
    rows = sorted(rows, key=lambda r: int(r[order]))
    series_file(
        dst, name, f"{title}，{len(rows)} 个",
        "只留每个探测的往返（微秒）",
        ["# 第几个,往返微秒"] + [f"{i},{round(float(r['rtt_in_ms']) * 1000)}" for i, r in enumerate(rows)],
    )


def extras(src, dst):
    """默认子集之外的全部时间序列。不转：02-Round-Trip-Times（没有序号和分组，不是时间序列）、
    08–10（网页和下载耗时，不是链路序列）。"""
    rows = load(os.path.join(src, "All-Carriers", "01-Throughput", "data.csv"))
    for (carrier, n, where, run), g in groups(rows, "carrier", "num_tcp_conn", "server_location", "run_num").items():
        east_west = where.split("-")[1].lower()
        throughput(dst, f"5gophers-thr-{carrier.lower()}-{n}tcp-{east_west}-run{int(run):03}.csv",
                   f"All-Carriers/01-Throughput（{carrier}、{n} 条 TCP、服务器 {where}、测量 {run}）", g)
    mm = os.path.join(src, "mmWave-only")
    rows = load(os.path.join(mm, "03-UE-Panel (LoS Tests)", "data.csv"))
    for (proto, n, where, radio, run), g in groups(rows, "protocol", "num_tcp_conn", "location", "radio_type",
                                                   "run_num").items():
        title = f"mmWave-only/03-UE-Panel（视距、地点 {where}、{radio}、测量 {run}"
        if proto == "ICMP":
            ping(dst, f"5gophers-los-ping-{radio.lower()}-{where.lower()}-run{int(run):03}.csv",
                 title + "、ICMP）", g, "seq_num")
        else:
            conns = int(float(n))
            throughput(dst, f"5gophers-los-{radio.lower()}-{where.lower()}-{conns}tcp-run{int(run):03}.csv",
                       title + f"、{conns} 条 TCP）", g)
    for name, short in (("data-locationA-(with-multipath).csv", "a-multipath"),
                        ("data-locationC-(no-multipath).csv", "c-nomultipath")):
        g = load(os.path.join(mm, "05-UE-Panel (NLoS Tests)", name))
        values = per_second(g, lambda r: (kbps(r["throughput_mbps"]), 1 if r["radio_type"] == "5G" else 0,
                                          1 if r["primitive_handoff_type"] else 0, r["obstruction_type"] or "-"))
        series_file(
            dst, f"5gophers-nlos-{short}.csv", f"mmWave-only/05-UE-Panel（{name}，遮挡测试），{len(values)} 秒",
            "只留每秒的下行吞吐（kbit/s）、在不在 5G、这一秒有没有切换、遮挡物（hand 手、human 人、- 没有）",
            ["# 秒,下行kbps,在5G,切换,遮挡"] + [f"{s},{v[0]},{v[1]},{v[2]},{v[3]}" for s, v in enumerate(values)],
        )
    rows = load(os.path.join(mm, "06-UE-Panel (Orientation Tests)", "data.csv"))
    for (angle, run), g in groups(rows, "orientation_angle_in_degrees", "run_num").items():
        throughput(dst, f"5gophers-orientation-{angle}deg-run{int(run):03}.csv",
                   f"mmWave-only/06-UE-Panel（手机朝向偏 {angle} 度、测量 {run}）", g)
    rows = load(os.path.join(mm, "07-UE-Panel (Distance Tests)", "data.csv"))
    for (dist, n, run), g in groups(rows, "distance_in_meters", "num_tcp_conn", "run_num").items():
        metres = int(float(dist))
        throughput(dst, f"5gophers-distance-{metres}m-{n}tcp-run{int(run):03}.csv",
                   f"mmWave-only/07-UE-Panel（距离 {metres} 米、{n} 条 TCP、测量 {run}）", g)
    for p in sorted(glob.glob(os.path.join(mm, "04-Ping-Traces (Latency Tests)", "*.log"))):
        rows = load(p)
        head = rows[0]
        if head["network_type"] == "5G" and head["target_server"] == "First-Hop":
            continue
        target = {"First-Hop": "firsthop", "US-East": "east", "US-West": "west"}[head["target_server"]]
        num = os.path.splitext(os.path.basename(p))[0].rsplit("-", 1)[1]
        ping(dst, f"5gophers-ping-{head['network_type'].lower()}-{target}-t{num}.csv",
             f"mmWave-only/04-Ping-Traces/{os.path.basename(p)}（{head['network_type']}、地点 {head['ue_location']}、"
             f"目标 {head['target_server']}）", rows, "probe_num")


def main():
    everything = "--all" in sys.argv[3:]
    src, dst = sys.argv[1], sys.argv[2]
    os.makedirs(dst, exist_ok=True)
    mob = os.path.join(src, "All-Carriers", "03-User-Mobility")
    for n in (1, 2):
        with open(os.path.join(mob, f"car-driving-trace-{n}.csv"), newline="") as f:
            rows = sorted(csv.DictReader(f), key=lambda r: int(r["seq_num"]))
        for short, col in CARRIERS:
            by = {int(r["seq_num"]): kbps(r[col + "_throughput_mbps"]) for r in rows}
            series, last = [], 0
            for s in range(max(by) + 1):
                last = by.get(s, last)
                series.append(last)
            full = len(series)
            while series and series[-1] < 100:
                series.pop()
            out = os.path.join(dst, f"5gophers-driving-{n}-{short}.csv")
            with open(out, "w") as f:
                f.write(
                    f"# {CITE}，car-driving-trace-{n} 里 {col} 的一列，{len(series)} 秒（原文 {full} 秒）\n"
                    "# 已修改：只留每秒的下行吞吐（8 条 TCP 合计，kbit/s）；秒按 seq_num，缺的秒沿用上一秒；"
                    "末尾一直低于 0.1 Mbps 的一段去掉（和测量停了分不开）；转换：scripts/5gophers-traces.py\n"
                    "# 秒,下行kbps\n"
                )
                for s, v in enumerate(series):
                    f.write(f"{s},{v}\n")
            print(out, len(series), full)
    with open(os.path.join(mob, "walking-trace.csv"), newline="") as f:
        rows = list(csv.DictReader(f))
    by = {}
    first = min(int(r["seq_num"]) for r in rows)
    for r in rows:
        by.setdefault(
            int(r["seq_num"]) - first,
            (kbps(r["throughput_mbps"]), 1 if r["radio_type"] == "5G" else 0, 1 if r["primitive_handoff_type"] else 0),
        )
    n = max(by) + 1
    out = os.path.join(dst, "5gophers-walking.csv")
    with open(out, "w") as f:
        f.write(
            f"# {CITE}，walking-trace，{n} 秒\n"
            "# 已修改：只留每秒的下行吞吐（kbit/s）、在不在 5G、这一秒有没有切换（primitive_handoff_type 非空）；"
            "秒从 0 起；缺的秒沿用上一秒；转换：scripts/5gophers-traces.py\n"
            "# 秒,下行kbps,在5G,切换\n"
        )
        last = (0, 0, 0)
        for s in range(n):
            cur = by.get(s)
            # 缺的秒沿用上一秒的吞吐和制式，但不重复记切换
            last = cur if cur else (last[0], last[1], 0)
            f.write(f"{s},{last[0]},{last[1]},{last[2]}\n")
    print(out, n)
    pings = sorted(glob.glob(os.path.join(src, "mmWave-only", "04-Ping-Traces (Latency Tests)", "*.log")))
    k = 0
    for p in pings:
        with open(p, newline="") as f:
            rows = sorted(csv.DictReader(f), key=lambda r: int(r["probe_num"]))
        if not rows or rows[0]["network_type"] != "5G" or rows[0]["target_server"] != "First-Hop":
            continue
        k += 1
        out = os.path.join(dst, f"5gophers-ping-5g-{k:02}.csv")
        with open(out, "w") as f:
            f.write(
                f"# {CITE}，mmWave-only/04-Ping-Traces/{os.path.basename(p)}（5G、地点 {rows[0]['ue_location']}、到第一跳），{len(rows)} 个\n"
                "# 已修改：只留每个探测的往返（微秒）；转换：scripts/5gophers-traces.py\n"
                "# 第几个,往返微秒\n"
            )
            for i, r in enumerate(rows):
                f.write(f"{i},{round(float(r['rtt_in_ms']) * 1000)}\n")
        print(out, len(rows))
    if everything:
        extras(src, dst)


if __name__ == "__main__":
    main()
