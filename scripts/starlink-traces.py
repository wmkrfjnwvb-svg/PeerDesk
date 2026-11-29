#!/usr/bin/env python3
"""Starlink 单向延迟数据集（Garcia、Sundberg、Brunstrom，ACM LEONET 2025，Zenodo doi:10.5281/zenodo.16275284，CC BY 4.0）
→ 仓库里的延迟轨迹子集，和合成 Starlink 类型（`crates/e2e/src/nettype.rs`）的校准统计。

用法：
  scripts/starlink-traces.py stats <StarlinkOWD.zip> [每隔几个取一个，默认 24]        校准统计（每个方向约 60 次测量）
  scripts/starlink-traces.py convert <StarlinkOWD.zip> <输出目录> <测量名>...          转换（测量名形如 2025-04-11-15-16-16，
                                                                                       下行、上行各出一个文件）

数据（数据集 README）：StarlinkOWD.zip 里每次测量一个方向一个小 zip（`<测量名>__dl.csv.zip`、`__ul.csv.zip`），
里面的 csv 三列 seq_nr、dl_t0 或 ul_t0（发送的硬件时间戳，从这次测量开始的纳秒）、owd_t0_t1（单向延迟，纳秒）。
每次测量约 50 秒、每秒约 3750 个包。缺的序号不一定是丢包（README：“occasionally the HW timestamp sending time readout can fail”），
所以这里不从缺号推丢包。读的时候 zipfile 校验 CRC：下载坏了的成员会报错，不会读出坏数据。

转换（改动写进每个文件的头注释，CC BY 4.0 要求注明修改）：按 60 ms 一格取单向延迟的中位（微秒），没有包的格沿用上一格；
每行“毫秒,单向延迟微秒”。

校准统计：
- 每次测量的中位单向延迟；
- 15 秒周期之间的台阶：每个 15 秒周期里（去掉尖峰）100 ms 中位的中位，减整体中位；
- 尖峰：每个周期里“100 ms 中位比整体中位高 5 ms 以上”的最长连续段的长度，和段里最高高出多少；
- 尖峰落在周期里的哪个位置（100 ms 一格的直方图，看是不是每 15 秒同一个位置）。
"""

import collections
import csv
import io
import os
import sys
import zipfile
from statistics import median

BIN_MS = 60


def read(z, name):
    """（相对测量开始的秒，单向延迟毫秒）的列表。"""
    inner = zipfile.ZipFile(io.BytesIO(z.read(name)))
    data = inner.read(inner.namelist()[0]).decode()
    pts = []
    for row in csv.reader(io.StringIO(data)):
        if not row or not row[0].strip().isdigit():
            continue
        pts.append((int(row[1]) / 1e9, int(row[2]) / 1e6))
    if not pts:
        return []
    t0 = pts[0][0]
    return [(t - t0, o) for t, o in pts]


def qs(v):
    v = sorted(v)
    if not v:
        return "（没有）"
    return f"p10 {v[len(v) // 10]:.1f} / p50 {v[len(v) // 2]:.1f} / p90 {v[len(v) * 9 // 10]:.1f}"


def stats(z, every):
    names = sorted(z.namelist())
    for d in ("dl", "ul"):
        picked = [n for n in names if n.endswith(f"__{d}.csv.zip")][::every]
        meds, steps, lengths, peaks = [], [], [], []
        phase = collections.Counter()
        for name in picked:
            pts = read(z, name)
            med = median(o for _, o in pts)
            meds.append(med)
            bins = {}
            for t, o in pts:
                bins.setdefault(int(t * 10), []).append(o)
            rel = {k: median(v) - med for k, v in bins.items()}
            for t, o in pts:
                if o > med + 5:
                    phase[int(t * 10) % 150] += 1
            for c in range(4):
                ks = [k for k in range(c * 150, (c + 1) * 150) if k in rel]
                if len(ks) < 140:
                    continue
                run = best = 0
                peak = 0.0
                for k in ks:
                    if rel[k] > 5:
                        run += 1
                        best = max(best, run)
                        peak = max(peak, rel[k])
                    else:
                        run = 0
                lengths.append(best * 100)
                peaks.append(peak)
                steps.append(median(rel[k] for k in ks if rel[k] <= 5))
        total = sum(phase.values()) or 1
        top = sorted(phase.items(), key=lambda x: -x[1])[:5]
        print(f"{'下行' if d == 'dl' else '上行'}：{len(meds)} 次测量")
        print(f"  中位单向 {qs(meds)} ms")
        print(f"  周期之间的台阶 {qs(steps)} ms")
        print(f"  每个周期最长的尖峰段 {qs(lengths)} ms，高出 {qs(peaks)} ms")
        print(f"  尖峰的包落在 15 秒周期里的位置（前 5 格，100 ms 一格）："
              + "，".join(f"{k / 10:.1f} s {v * 100 / total:.1f}%" for k, v in top))


def convert(z, dst, stems):
    os.makedirs(dst, exist_ok=True)
    for stem in stems:
        for d in ("dl", "ul"):
            pts = read(z, f"{stem}__{d}.csv.zip")
            bins = {}
            for t, o in pts:
                bins.setdefault(int(t * 1000) // BIN_MS, []).append(o)
            last_bin = max(bins)
            path = os.path.join(dst, f"starlink-{stem}-{d}.csv")
            last = None
            with open(path, "w") as f:
                f.write(
                    "# Starlink 单向延迟（Garcia、Sundberg、Brunstrom，ACM LEONET 2025，doi:10.5281/zenodo.16275284，CC BY 4.0），"
                    f"测量 {stem} 的{'下行' if d == 'dl' else '上行'}\n"
                    f"# 已修改：按 {BIN_MS} ms 一格取单向延迟的中位，没有包的格沿用上一格；转换：scripts/starlink-traces.py\n"
                    "# 毫秒,单向延迟微秒\n"
                )
                for b in range(last_bin + 1):
                    if b in bins:
                        last = round(median(bins[b]) * 1000)
                    if last is not None:
                        f.write(f"{b * BIN_MS},{last}\n")
            print("写出", path, last_bin + 1, "格")


def main():
    cmd, zpath, *rest = sys.argv[1:]
    z = zipfile.ZipFile(zpath)
    if cmd == "stats":
        stats(z, int(rest[0]) if rest else 24)
    elif cmd == "convert":
        convert(z, rest[0], rest[1:])
    else:
        raise SystemExit(f"不认识的命令 {cmd}")


if __name__ == "__main__":
    main()
