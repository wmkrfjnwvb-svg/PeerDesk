#!/usr/bin/env python3
"""5Gophers 1.0（Narayanan 等，WWW'20，doi:10.1145/3366423.3380169，CC BY 4.0）→ 仓库里的 5G 轨迹子集。

用法：scripts/5gophers-traces.py <解开的 5Gophers-v1.0 目录> <输出目录>
（解开：tar -xJf docs/research/data/5gophers/5gophers-v1.0.tar.xz -C <空目录>）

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


def main():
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


if __name__ == "__main__":
    main()
