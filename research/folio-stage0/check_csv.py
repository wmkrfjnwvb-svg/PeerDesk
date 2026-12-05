#!/usr/bin/env python3
"""核对 out/ 里每个分析 CSV 是否完整：行数等于场景帧数、每个字段都非空、能转成数。
磁盘写满时会留下截断的 CSV，汇总前必须先过这一关。坏的文件名打到标准输出，返回码非 0。"""
import csv, glob, os, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
frames = {}
bad = []
for p in sorted(glob.glob(os.path.join(HERE, "out", "*.csv"))):
    n = os.path.basename(p)[:-4]
    if n.startswith("psnr_"):
        continue
    scene = n.replace("cell_", "").replace("settled_", "")
    if scene not in frames:
        frames[scene] = int(subprocess.run(
            ["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries",
             "stream=nb_read_packets", "-of", "csv=p=0", os.path.join(HERE, "corpus", scene + ".mkv")],
            capture_output=True, text=True).stdout.strip().strip(","))
    rows = list(csv.reader(open(p)))
    # ffprobe 数的是包，解码出来的帧数可能多 1（末尾补帧），容许差 1。
    ok = abs(len(rows) - 1 - frames[scene]) <= 1 and all(len(r) == len(rows[0]) and all(c != "" for c in r) for r in rows)
    if ok:
        try:
            [float(c) for r in rows[1:] for c in r]
        except ValueError:
            ok = False
    print(("ok   " if ok else "BAD  ") + n, len(rows) - 1, "/", frames[scene])
    if not ok:
        bad.append(n)
sys.exit(1 if bad else 0)
