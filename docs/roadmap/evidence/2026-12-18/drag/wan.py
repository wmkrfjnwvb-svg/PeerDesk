"""跨方向队列独立。实测顺序在运行前固定，保留所有轮次。"""
import csv
import gzip
import math
from pathlib import Path
from collections import defaultdict
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ORDER = ("old", "new", "new", "old", "new", "old", "old", "new")
FIELDS = ["stage", "id", "us", "w", "h", "sse"]
SAMPLES = len(range(70, 1400, 13)) * len(range(6, 2240, 13))


def positions(rows):
    stages = defaultdict(list)
    for row in rows:
        stages[row["stage"]].append(tuple(int(row[k]) for k in FIELDS[1:]))
    assert set(stages) == {"send", "inject", "capture", "display"}
    assert [x[0] for x in stages["send"]] == list(range(1, 61))
    assert stages["display"][-1][0] == 60
    for events in stages.values():
        assert all(a[0] <= b[0] and a[1] <= b[1] for a, b in zip(events, events[1:]))
    times = []
    scores = []
    for n, start, *_ in stages["send"]:
        inject, capture, display = (next(x for x in stages[tag] if x[0] >= n)
                                    for tag in ("inject", "capture", "display"))
        pos, finish, w, h, sse = display
        assert start <= inject[1] <= capture[1] <= finish
        times.append((finish - start, n == pos, (w, h) == (2240, 1400)))
        if pos == n:
            scores.append(10 * math.log10(SAMPLES * 255 ** 2 / max(sse, 1)))
    return times, scores


def summarize(label, times, scores):
    ms = sorted(x[0] / 1000 for x in times)
    exact = sum(x[1] for x in times)
    full = sum(x[2] for x in times)
    assert len(scores) == exact
    quality = statistics.median(scores) if scores else float("nan")
    print(f"{label} 追上 {len(ms)} 逐个 {exact} 全尺寸 {full} "
          f"中位 {statistics.median(ms):.1f} P95 {ms[math.ceil(.95 * len(ms)) - 1]:.1f} "
          f"最长 {ms[-1]:.1f} ms 逐个显示的亮度 PSNR 中位 {quality:.2f} dB", flush=True)


def matched(groups):
    def first(rows):
        shown = {}
        for row in rows:
            if row["stage"] == "display" and int(row["id"]) > 0:
                shown.setdefault(int(row["id"]), row)
        return {k: 10 * math.log10(SAMPLES * 255 ** 2 / max(1, int(row["sse"])))
                for k, row in shown.items() if (int(row["w"]), int(row["h"])) == (2240, 1400)}

    paired = []
    for i in range(0, len(ORDER), 2):
        items = {ORDER[k]: first(groups[f"{ORDER[k]}-{k+1}"]) for k in (i, i+1)}
        old, new = items["old"], items["new"]
        paired.extend((old[k], new[k]) for k in sorted(old.keys() & new.keys()))
    a, b = zip(*paired)
    print(f"配对位置 {len(paired)} 亮度 PSNR 中位 {statistics.median(a):.2f} → "
          f"{statistics.median(b):.2f} dB，上升 {sum(y > x for x, y in paired)}，"
          f"持平 {sum(y == x for x, y in paired)}，下降 {sum(y < x for x, y in paired)}")


def check(path):
    groups = defaultdict(list)
    with gzip.open(path, "rt") as f:
        for row in csv.DictReader(f):
            groups[row["run"]].append(row)
    assert list(groups) == [f"{v}-{i}" for i, v in enumerate(ORDER, 1)]
    pooled = {v: ([], []) for v in ORDER}
    for group, rows in groups.items():
        times, scores = positions(rows)
        summarize(group, times, scores)
        a, b = pooled[group.split("-")[0]]
        a.extend(times)
        b.extend(scores)
    for label, (times, scores) in pooled.items():
        summarize(path.stem + " " + label, times, scores)
    matched(groups)


def run(folder, rate):
    out = folder / str(rate)
    out.mkdir(exist_ok=False)
    for index, label in enumerate(ORDER, 1):
        name = f"{label}-{index}"
        print("running", rate, name, flush=True)
        with (out / f"{name}.csv").open("x") as stream, (out / f"{name}.log").open("x") as log:
            subprocess.run([folder / ("loop-" + label), "90", "6000", str(rate)],
                           cwd=folder, stdout=stream, stderr=log, check=True, timeout=65)
    archive = folder / f"rate-{rate}.csv.gz"
    with gzip.open(archive, "xt") as dest:
        writer = csv.writer(dest)
        writer.writerow(["run", *FIELDS])
        for index, label in enumerate(ORDER, 1):
            name = f"{label}-{index}"
            with (out / f"{name}.csv").open() as f:
                rows = csv.reader(f)
                assert next(rows) == FIELDS
                for row in rows:
                    writer.writerow([name, *row])
    check(archive)


if __name__ == "__main__":
    for rate in (15, 6):
        if len(sys.argv) > 1:
            run(Path(sys.argv[1]).resolve(), rate)
        else:
            check(HERE / f"rate-{rate}.csv.gz")
