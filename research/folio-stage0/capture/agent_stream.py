#!/usr/bin/env python3
"""把仓库里的真实文档按 Agent 的出字节奏流式打到终端。

节奏：每秒约 60 个 token（按 4 个字符一个 token 切），每 12–25 行停 1.5–3 秒（等工具），
随机种子固定，所以每次采集内容相同。
用法：agent_stream.py 文件 时长秒 [token每秒]
"""
import random, sys, time
import vt

vt.setup()
vt.wait_go()
path, dur = sys.argv[1], float(sys.argv[2])
rate = float(sys.argv[3]) if len(sys.argv) > 3 else 60.0
rng = random.Random(20261205)
text = open(path, encoding="utf-8").read()
t0 = time.time()
i = 0
lines_since_pause = 0
next_pause = rng.randint(12, 25)
while time.time() - t0 < dur and i < len(text):
    n = rng.choice([2, 3, 4, 4, 5, 6])
    chunk = text[i : i + n]
    i += n
    sys.stdout.write(chunk)
    sys.stdout.flush()
    lines_since_pause += chunk.count("\n")
    if lines_since_pause >= next_pause:
        time.sleep(rng.uniform(1.5, 3.0))
        lines_since_pause = 0
        next_pause = rng.randint(12, 25)
    else:
        time.sleep(rng.expovariate(rate))
# CI 采集时窗口要留到录制结束（Windows Terminal 在程序退出后会关掉标签页）
if vt.CFG:
    time.sleep(600)
