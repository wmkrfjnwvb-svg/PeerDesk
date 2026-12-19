"""只读复算合成画面编号的单机回环对照。标准库，时间为微秒。"""
from collections import defaultdict
import csv
from math import ceil
from pathlib import Path

def check():
    root = Path(__file__).resolve().parent
    runs = defaultdict(list)
    with (root / "clicks.csv").open(encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f):
            runs[row["scene"], row["version"], int(row["round"])].append(row)
    scenes = {"tile-build": 2, "tile-idle": 2, "tile-cross": 8, "h264-1080p": 2}
    print("scene,version,count,p50_us,p95_us,p99_us,max_us")
    for scene, count in scenes.items():
        times = {}
        for version in ("before", "after"):
            samples = []
            for n in range(1, count + 1):
                rows = runs.pop((scene, version, n))
                if [int(r["n"]) for r in rows] != list(range(1, 65)):
                    raise ValueError((scene, version, n, "画面编号缺失或重复"))
                intervals = [int(r["interval_ms"]) for r in rows]
                if times.setdefault(n, intervals) != intervals:
                    raise ValueError((scene, n, "输入间隔不一致"))
                for row in rows:
                    us = int(row["click_to_present_us"])
                    if not 0 <= int(row["inject_to_present_us"]) <= us:
                        raise ValueError((scene, version, n, "阶段时间异常"))
                    samples.append(us)
            samples.sort()
            print(scene, version, len(samples),
                  *(samples[ceil(len(samples) * p / 100) - 1] for p in (50, 95, 99, 100)),
                  sep=",")
    if runs:
        raise ValueError("有未归类的样本")

if __name__ == "__main__":
    check()
