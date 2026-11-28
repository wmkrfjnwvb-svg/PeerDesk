#!/usr/bin/env python3
"""Starlink 单向延迟数据集（Garcia、Sundberg、Brunstrom，ACM LEONET 2025，Zenodo doi:10.5281/zenodo.16275284，CC BY 4.0）
→ 仓库里的延迟轨迹子集，外加 15 秒边界跳变的核对。

用法：
  scripts/starlink-traces.py list <StarlinkOWD.zip>                       列出文件和大小
  scripts/starlink-traces.py convert <StarlinkOWD.zip> <输出目录> <成员名>...   转换（成员名不带 _dl/_ul，下行和上行各出一个文件）
  scripts/starlink-traces.py check <StarlinkOWD.zip> <成员名>...           只核对，不写文件

数据（数据集 README）：每个文件三列 seq_nr、dl_t0 或 ul_t0（发送的硬件时间戳，从这次测量开始的纳秒）、owd_t0_t1（单向延迟，纳秒）。
缺的序号不一定是丢包（README：“occasionally the HW timestamp sending time readout can fail”），所以这里不从缺号推丢包。

转换（改动写进每个文件的头注释，CC BY 4.0 要求注明修改）：
- 只取一次测量的前 120 秒；
- 按 60 ms 一格，取格里单向延迟的中位（微秒），没有包的格沿用上一格；
- 每行“毫秒,单向延迟微秒”。

核对：每秒的中位单向延迟，相邻两秒的差超过 `JUMP_MS` 算一次跳变；看跳变之间的间隔是不是 15 秒的整数倍（误差 ±1 秒）。
Starlink 每 15 秒全网重新分配一次卫星（UTC 第 12、27、42、57 秒），类型调研第 1 节。
"""

import csv
import io
import os
import sys
import zipfile
from statistics import median

KEEP_S = 120
BIN_MS = 60
JUMP_MS = 3.0


def members(z):
    return sorted(n for n in z.namelist() if n.endswith("_dl") or n.endswith("_ul") or n.endswith("_dl.csv") or n.endswith("_ul.csv"))


def read(z, name):
    """（发送时刻秒，单向延迟微秒）的列表。"""
    out = []
    with z.open(name) as f:
        for row in csv.reader(io.TextIOWrapper(f)):
            if not row or not row[0].strip().isdigit():
                continue
            t0, owd = int(row[1]), int(row[2])
            out.append((t0 / 1e9, owd / 1e3))
    return out


def find(z, stem, direction):
    for n in z.namelist():
        base = os.path.basename(n)
        if base.startswith(stem) and (base.endswith(f"_{direction}") or base.endswith(f"_{direction}.csv")):
            return n
    raise SystemExit(f"没有 {stem} 的 {direction}")


def per_second(samples):
    by = {}
    for t, owd in samples:
        by.setdefault(int(t), []).append(owd)
    return {s: median(v) for s, v in by.items()}


def jumps(samples):
    sec = per_second(samples)
    keys = sorted(sec)
    return [b for a, b in zip(keys, keys[1:]) if b == a + 1 and abs(sec[b] - sec[a]) / 1e3 > JUMP_MS]


def check(samples):
    j = jumps(samples)
    gaps = [b - a for a, b in zip(j, j[1:])]
    on = sum(1 for g in gaps if min(g % 15, 15 - g % 15) <= 1)
    return j, gaps, on


def convert(samples, name, direction, dst):
    t_start = samples[0][0] if samples else 0
    bins = {}
    for t, owd in samples:
        rel = t - t_start
        if rel >= KEEP_S:
            break
        bins.setdefault(int(rel * 1000) // BIN_MS, []).append(owd)
    path = os.path.join(dst, f"starlink-{name}-{direction}.csv")
    last = None
    with open(path, "w") as f:
        f.write(
            f"# Starlink 单向延迟（Garcia、Sundberg、Brunstrom，ACM LEONET 2025，doi:10.5281/zenodo.16275284，CC BY 4.0），"
            f"测量 {name} 的{'下行' if direction == 'dl' else '上行'}，前 {KEEP_S} 秒\n"
            f"# 已修改：按 {BIN_MS} ms 一格取单向延迟的中位，没有包的格沿用上一格；转换：scripts/starlink-traces.py\n"
            "# 毫秒,单向延迟微秒\n"
        )
        for b in range(KEEP_S * 1000 // BIN_MS):
            if b in bins:
                last = round(median(bins[b]))
            if last is not None:
                f.write(f"{b * BIN_MS},{last}\n")
    return path


def main():
    cmd, zpath, *rest = sys.argv[1:]
    z = zipfile.ZipFile(zpath)
    if cmd == "list":
        for info in z.infolist()[:40]:
            print(info.filename, info.file_size)
        print("共", len(z.infolist()), "个文件")
        return
    if cmd == "convert":
        dst, names = rest[0], rest[1:]
        os.makedirs(dst, exist_ok=True)
    else:
        dst, names = None, rest
    for stem in names:
        for d in ("dl", "ul"):
            samples = read(z, find(z, stem, d))
            j, gaps, on = check([s for s in samples if s[0] - samples[0][0] < KEEP_S])
            owds = sorted(o for _, o in samples)
            print(
                f"{stem} {d}: {len(samples)} 个包，单向延迟 p10/p50/p90 = "
                f"{owds[len(owds) // 10] / 1e3:.1f}/{owds[len(owds) // 2] / 1e3:.1f}/{owds[len(owds) * 9 // 10] / 1e3:.1f} ms；"
                f"前 {KEEP_S} 秒跳变（> {JUMP_MS} ms）{len(j)} 次，间隔 {gaps}，其中 {on}/{len(gaps)} 是 15 秒的整数倍（±1 秒）"
            )
            if dst:
                print("  写出", convert(samples, os.path.basename(stem), d, dst))


if __name__ == "__main__":
    main()
