#!/usr/bin/env python3
"""Sunway 大学多运营商吞吐数据（Kabeer、Nuriftitah、Nordin，2026，Mendeley Data V1，
doi:10.17632/8vvn3k3hmz.1，CC BY 4.0）→ 蜂窝上行吞吐轨迹。

用法：scripts/sunway-traces.py [仓库根目录]
输入：crates/e2e/traces/sunway/upstream/8vvn3k3hmz-v1-throughput.zip（原样保存的上游压缩包，只读不解压到盘上）。
输出：crates/e2e/traces/sunway/*.csv 和 crates/e2e/traces/NEW-2027-01-02-sunway.csv。

做了什么：
- 按（运营商、移动方式、用途、日期）分组，按时间排序，间隔超过 5 秒处切开；
- 只转 Use_Case=Upload 且时长不少于 30 秒的段。下载段大多停在约 2.5 Mbit/s（像是服务器或应用限速，
  不是链路容量），YouTube 段是应用按需取数，两者都不能当容量，不转；
- 每秒取落在这一秒里的各行吞吐的平均值（约 0.5 秒一行；NR 行和 LTE 行交替记的是同一个总吞吐，不相加）；
  没有行的秒沿用上一秒；
- 只留秒和上行 kbit/s；经纬度、PCI、波束号、频点、RSRP 等全部不带。
"""

import csv
import io
import os
import sys
import zipfile
from collections import defaultdict
from datetime import datetime

MIN_S = 30
GAP_S = 5


def main():
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..")
    traces = os.path.join(root, "crates/e2e/traces")
    out = os.path.join(traces, "sunway")
    with zipfile.ZipFile(os.path.join(out, "upstream/8vvn3k3hmz-v1-throughput.zip")) as z:
        [name] = z.namelist()
        with z.open(name) as f:
            data = list(csv.DictReader(io.TextIOWrapper(f, "utf-8-sig", newline="")))
    groups = defaultdict(list)
    for r in data:
        if r["Use_Case"] != "Upload":
            continue
        t = datetime.strptime(r["Time"], "%Y-%m-%d %H:%M:%S.%f")
        groups[(t.strftime("%Y-%m-%d"), r["Operator"].split()[-1], r["Mobility_Mode"].lower())].append(
            (t, float(r["Throughput_Mbps"]), r["System"] == "NR"))
    registry = []
    for (day, op, mobility), rows in sorted(groups.items()):
        rows.sort()
        runs = [[rows[0]]]
        for row in rows[1:]:
            if (row[0] - runs[-1][-1][0]).total_seconds() > GAP_S:
                runs.append([])
            runs[-1].append(row)
        n_run = 0
        for run in runs:
            seconds = defaultdict(list)
            for t, mbps, _ in run:
                seconds[int((t - run[0][0]).total_seconds())].append(mbps)
            n = max(seconds) + 1
            if (run[-1][0] - run[0][0]).total_seconds() < MIN_S:
                continue
            n_run += 1
            trace = f"sunway-up-{mobility}-{op.lower()}-{day.replace('-', '')}-{n_run}"
            nr = sum(x[2] for x in run) / len(run)
            filled = n - len(seconds)
            with open(os.path.join(out, trace + ".csv"), "w", encoding="utf-8", newline="\n") as f:
                f.write(
                    "# Sunway 大学多运营商吞吐数据（Kabeer 等，2026，doi:10.17632/8vvn3k3hmz.1，CC BY 4.0），"
                    f"上行，{mobility}，运营商 {op}，{day}，{n} 秒\n"
                    "# 已修改：只留每秒上行吞吐（kbit/s，约 0.5 秒一点取平均）；缺的秒沿用上一秒；去掉位置和小区信息；"
                    "转换：scripts/sunway-traces.py\n"
                    "# 秒,上行kbps\n")
                last = 0
                for s in range(n):
                    if s in seconds:
                        last = round(sum(seconds[s]) / len(seconds[s]) * 1000)
                    f.write(f"{s},{last}\n")
            registry.append(dict(dataset="sunway-throughput", trace=trace, stratum=mobility,
                                 condition=f"上行 运营商{op} NR样本{nr:.0%}", group=f"{day}-{op}",
                                 kind="uplink-throughput", operator=op, direction="up",
                                 nr_share=f"{nr:.3f}", seconds=n, filled_seconds=filled))
            print(trace, n, f"nr={nr:.2f}", f"filled={filled}")
    with open(os.path.join(traces, "NEW-2027-01-02-sunway.csv"), "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, list(registry[0]), lineterminator="\n")
        w.writeheader()
        w.writerows(registry)


if __name__ == "__main__":
    main()
