#!/usr/bin/env python3
"""按记录的节奏把 rec.py 录下的真实输出写回终端。

用法：replay.py 记录文件 [起始秒] [时长秒] [最大停顿秒]
长时间没有输出的停顿压到“最大停顿”，其余节奏不变。
"""
import json, os, sys, time

path = sys.argv[1]
start = float(sys.argv[2]) if len(sys.argv) > 2 else 0.0
dur = float(sys.argv[3]) if len(sys.argv) > 3 else 1e9
maxgap = float(sys.argv[4]) if len(sys.argv) > 4 else 2.0
prev = None
t_used = 0.0
for line in open(path):
    t, hexs = json.loads(line)
    if t < start:
        continue
    gap = 0.0 if prev is None else min(t - prev, maxgap)
    prev = t
    if t_used + gap > dur:
        break
    time.sleep(gap)
    t_used += gap
    os.write(1, bytes.fromhex(hexs))
