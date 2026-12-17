"""按相邻两轮的预分配顺序复核结算位置。时间为微秒，P95 用最近秩。"""
import csv
import gzip
import math
from collections import Counter
from pathlib import Path
from random import Random
from statistics import median

ROOT = Path(__file__).resolve().parent


def read(name):
    with gzip.open(ROOT / name, "rt", newline="", encoding="utf-8") as source:
        return [{k: v if k == "stage" else int(v) for k, v in row.items()}
                for row in csv.DictReader(source)]


def assignments():
    rand = Random(709)
    for n in range(2):
        pairs = ["10", "01"] * 30
        rand.shuffle(pairs)
        order = (ROOT / f"order{n}.txt").read_text().strip()
        assert order == "".join(pairs)
        yield order


def p95(values):
    return sorted(values)[math.ceil(len(values) * 0.95) - 1]


def central_range(differences):
    # 在相邻对独立的假设下，用符号检验的次序统计量估计配对差中位数的 95% 区间。
    ordered = sorted(differences)
    n = len(ordered)
    tail = 0
    for k in range(n // 2):
        tail += math.comb(n, k)
        if tail * 40 > 2**n:
            return ordered[k], ordered[-k - 1]
    raise ValueError(n)


def compare(events, paired):
    for stage in ("white", "black"):
        rows = [row for row in events if row["stage"] == stage]
        for key in ("source_to_pixel", "pull", "wait", "queue", "busy", "return",
                    "link", "assembly", "decode", "submit"):
            groups = [[r[key] for r in rows if r["local"] == on] for on in (0, 1)]
            print(stage, key, "median", *map(median, groups), "P95", *map(p95, groups), end=" ")
            if paired:
                before, after = groups
                assert len(before) == len(after) == 120
                delta = [y - x for x, y in zip(before, after)]
                print("同对差中位", median(delta), "提前", sum(x < 0 for x in delta),
                      "持平", delta.count(0), "区间", central_range(delta))
            else:
                print()


def check(trial, sessions, orders):
    paired = trial == "crossed"
    count = 120 if paired else 32
    jobs = read(f"{trial}-jobs.csv.gz")
    clocks = read(f"{trial}-clocks.csv.gz")
    nulls = Counter()
    total = Counter()
    for rec in sessions:
        run = int(rec["run"])
        order = orders[run] if paired else rec["mode"] * (count + 1)
        assert rec["bad"] == rec["expired"] == "0"
        calls = [job for job in jobs if job["run"] == run]
        frames = [job for job in calls if job["bytes"]]
        assert len(frames) == int(rec["sent"]) == int(rec["shown"]) == 3 * (count + 1)
        assert [j["frame"] for j in frames] == list(range(1, len(frames) + 1))
        assert all(j["settled"] == 0 for j in frames)
        # 本场每幅只有一片，K 计入 VIDEO_HEADER_LEN，视频字节不计。
        assert all(12 < j["bytes"] < 1200 for j in frames)
        assert sum(j["bytes"] - 12 for j in frames) == int(rec["video_bytes"])
        for j in calls:
            if j["bytes"]:
                continue
            f = j["frame"]
            assert f % 3 == 0 and 3 <= f <= len(frames)
            if f == len(frames) and paired:
                assert j["settled"] == 0  # 末次补图之后没有新一轮
                continue
            choice = int(order[f // 3 - 1])
            assert j["settled"] == choice
            nulls[choice] += 1
            if not choice:
                for k in ("queue", "busy", "return"):
                    total[k] += j[k]
        times = [t for t in clocks if t["run"] == run]
        assert len(times) == 1 + 2 * count and times[0]["stage"] == "initial"
        for idx, row in enumerate(times[1:]):
            event = idx // 2 + 1
            assert row["event"] == event and row["stage"] == ("white", "black")[idx % 2]
            assert row["frame"] == 3 * event + idx % 2 + 1
            assert row["bytes"] == frames[row["frame"] - 1]["bytes"]
            assert row["host_to_sink"] == sum(row[k] for k in
                ("wait", "queue", "busy", "return", "link", "assembly", "decode", "submit"))
            choice = int(order[event - 1])
            if not paired:
                assert row["local"] == choice
            row["local"] = choice
        print(trial, run, "视频 B", rec["video_bytes"], "首幅", times[0]["source_to_pixel"])
    print("空回调", nulls[0], "就地", nulls[1], "原回调累计", dict(total))
    compare(clocks, paired)


if __name__ == "__main__":
    expected = list(assignments())
    with (ROOT / "runs.csv").open(encoding="utf-8") as data:
        runs = list(csv.DictReader(data))
    for name, n in (("abba", 4), ("crossed", 2)):
        records = [r for r in runs if r["trial"] == name]
        assert len(records) == n and len({r["video_bytes"] for r in records}) == 1
        check(name, records, expected)
