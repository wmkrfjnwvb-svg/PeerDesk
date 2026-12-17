"""按试验顺序列出每一组。时间单位为微秒，取样次数含结束检查。"""
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parent


def records(name):
    with (ROOT / name).open(encoding="utf-8", newline="") as src:
        for row in csv.DictReader(src):
            yield (row["run"], int(row["pair"]), row["version"]), row


def timing(record):
    changes = [t for kind, t, _ in record if kind == "wake"]
    pictures = [(t, v) for kind, t, v in record if kind == "shown"]
    reads = [t for kind, t, _ in record if kind == "read"]
    rise, fall = changes
    white = next(t for t, v in pictures if v > 215)
    black = next(t for t, v in pictures if t > white and v < 40)
    assert rise < white < fall < black
    assert any(fall <= t < black for t in reads)
    return pictures[0][0], white - rise, black - fall, pictures[-1][0] - fall, len(reads)


def main():
    events = defaultdict(list)
    for key, r in records("events.csv"):
        events[key].append((r["kind"], int(r["us"]), int(r["value"])))
    series = {}
    for key, r in records("sessions.csv"):
        assert key not in series
        assert int(r["bad"]) == int(r["expired"]) == 0
        assert int(r["delivered"]) == int(r["sent"]) == sum(k == "shown" for k, _, _ in events[key])
        series[key] = (*timing(events[key]), int(r["sent"]), int(r["video_bytes"]))
    assert set(series) == set(events) and len(series) == 48
    print("各项中位数依次为首幅、变白、恢复黑色、恢复后末幅、取样次数、交付帧数、视频字节")
    for run, n in (("explore", 4), ("paired", 8), ("verify", 12)):
        results = []
        for variant in ("base", "retry"):
            group = [series[run, i, variant] for i in range(1, n + 1)]
            print(run, variant, tuple(map(median, zip(*group))))
            results.append(group)
        pairs = list(zip(*results))
        print("恢复提前", sum(b[2] < a[2] for a, b in pairs), "/", n)
        print("帧数与字节相同", sum(a[-2:] == b[-2:] for a, b in pairs), "/", n)


if __name__ == "__main__":
    main()
