#!/usr/bin/env python3
"""Lumos5G 1.0（Narayanan 等，IMC'20，doi:10.1145/3419394.3423629，CC BY 4.0）→ 仓库里的 5G 毫米波下行吞吐轨迹子集。

用法：scripts/lumos5g-traces.py <lumos5g-v1.0-no-location.csv.xz> <输出目录> [--all]
（--all：除默认那 8 条外，再把其余 110 次测量整段转出来，不截 600 秒，文件名带类别、方向、测量号，
例如 lumos5g-walking-acw-run017.csv。默认 8 条的名字和内容不变。）

输入是 docs/research/data/lumos5g/ 里已经去掉位置列（latitude、longitude、compassDirection）的那份。
做了什么（改动写进每个文件的头注释，CC BY 4.0 要求注明修改）：
- 按 run_num 分成各次测量；步行（walking）、开车（driving）各取最长的 4 次；每次只留前 600 秒（按 seq_num 排序）；
- 只留三列：第几秒（从 0 起）、下行吞吐（原文 Throughput，iPerf 3.7 测的 TCP 下行，Mbps → kbps）、这一秒在不在 5G
  （nrStatus 是 CONNECTED 为 1，否则为 0：手机掉回了 4G）；
- 4G 的秒照样留着（a3-plan 第 19 节：真实的毫米波会话就会掉回 4G 再回来，是切换的样本）；
- 缺的秒沿用上一秒。
"""

import csv
import io
import lzma
import os
import sys
from collections import defaultdict

KEEP_S = 600
PER_MODE = 4


def write(out, rows, keep, title):
    """一次测量写成一个文件；keep 是最多留几秒（None 不截）。"""
    rows = sorted(rows, key=lambda r: float(r["seq_num"]))
    by = {}
    for r in rows:
        s = int(float(r["seq_num"])) - int(float(rows[0]["seq_num"]))
        by.setdefault(s, (round(float(r["Throughput"]) * 1000), 1 if r["nrStatus"] == "CONNECTED" else 0))
    last = (0, 0)
    n = max(by) + 1 if keep is None else min(keep, max(by) + 1)
    length = f"整段 {n} 秒" if keep is None else f"前 {n} 秒"
    with open(out, "w") as f:
        f.write(
            f"# Lumos5G 1.0（Narayanan 等，IMC'20，doi:10.1145/3419394.3423629，CC BY 4.0），{title}，{length}\n"
            "# 已修改：去掉了位置列；只留每秒的下行吞吐（kbit/s）和是否在 5G；缺的秒沿用上一秒；转换：scripts/lumos5g-traces.py\n"
            "# 秒,下行kbps,在5G\n"
        )
        for s in range(n):
            last = by.get(s, last)
            f.write(f"{s},{last[0]},{last[1]}\n")
    print(out, n)


def main():
    everything = "--all" in sys.argv[3:]
    src, dst = sys.argv[1], sys.argv[2]
    os.makedirs(dst, exist_ok=True)
    runs = defaultdict(list)
    with lzma.open(src, "rt", newline="") as f:
        for r in csv.DictReader(f):
            runs[(r["mobility_mode"], r["run_num"])].append(r)
    done = set()
    for mode in ("walking", "driving"):
        picked = sorted((k for k in runs if k[0] == mode), key=lambda k: (-len(runs[k]), int(k[1])))[:PER_MODE]
        for i, key in enumerate(picked, 1):
            done.add(key)
            out = os.path.join(dst, f"lumos5g-{mode}-{i}.csv")
            write(out, runs[key], KEEP_S, f"{mode} 的第 {i} 条（测量 {key[1]}）")
    if not everything:
        return
    for key in sorted(set(runs) - done, key=lambda k: (k[0], int(k[1]))):
        mode, run = key
        direction = runs[key][0]["trajectory_direction"]
        out = os.path.join(dst, f"lumos5g-{mode}-{direction.lower()}-run{int(run):03}.csv")
        write(out, runs[key], None, f"{mode}（方向 {direction}，测量 {run}）")


if __name__ == "__main__":
    main()
