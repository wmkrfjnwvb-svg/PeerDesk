"""只用同一个本机单调时钟。未出现的中间位置计入追上用时，不把它算作单独显示。"""
from collections import defaultdict
import csv
import gzip
import math
from pathlib import Path
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ORDER = ("old", "new", "new", "old", "new", "old", "old", "new")


def points(rows):
    stages = defaultdict(list)
    for row in rows:
        pos, at, width, height = (int(row[k]) for k in ("id", "us", "w", "h"))
        stages[row["stage"]].append((pos, at, width, height))
    sent = stages["send"]
    shown = stages["display"]
    assert [item[0] for item in sent] == list(range(1, 61)) and shown[-1][0] == 60
    for events in stages.values():
        assert all(a[0] <= b[0] and a[1] <= b[1] for a, b in zip(events, events[1:]))
    result = []
    for n, start, _, _ in sent:
        injection = next(x for x in stages["inject"] if x[0] >= n)
        capture = next(x for x in stages["capture"] if x[0] >= n)
        pos, finish, w, h = next(x for x in shown if x[0] >= n)
        assert start <= injection[1] <= capture[1] <= finish
        result.append((n, pos, finish - start, (w, h) == (2240, 1400)))
    return result


def summary(name, rows):
    ms = sorted(item[2] / 1000 for item in rows)
    exact = sum(n == displayed for n, displayed, _, _ in rows)
    full = sum(r[3] for r in rows)
    print(f"{name} 追上 {len(rows)} 逐个显示 {exact} 全尺寸 {full} "
          f"P50 {statistics.median(ms):.1f} P95 {ms[math.ceil(len(ms)*.95)-1]:.1f} "
          f"最大 {ms[-1]:.1f} ms")
    return exact, full


def check(path):
    groups = defaultdict(list)
    with gzip.open(path, "rt") as f:
        for row in csv.DictReader(f):
            groups[row["run"]].append(row)
    pooled = defaultdict(list)
    assert list(groups) == [f"{label}-{index}" for index, label in enumerate(ORDER, 1)]
    for group, events in groups.items():
        data = points(events)
        summary(group, data)
        pooled[group.split("-")[0]].extend(data)
    return [summary(label, pooled[label]) for label in ("old", "new")]


def archive(out, inputs):
    assert len(inputs) == len(ORDER)
    with gzip.open(out, "xt") as dest:
        writer = csv.writer(dest)
        writer.writerow(("run", "stage", "id", "us", "w", "h"))
        for index, (label, src) in enumerate(zip(ORDER, inputs), 1):
            with src.open() as f:
                rows = csv.reader(f)
                assert next(rows) == ["stage", "id", "us", "w", "h"]
                for row in rows:
                    writer.writerow([f"{label}-{index}", *row])


def run(work):
    inputs = []
    for num, label in enumerate(ORDER, 1):
        path = work / f"{label}-{num}.csv"
        with path.open("x") as stream:
            subprocess.run([str(work / ("loop-" + label)), "90"],
                           cwd=work, stdout=stream, check=True)
        inputs.append(path)
    out = work / "runs.csv.gz"
    archive(out, inputs)
    check(out)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        run(Path(sys.argv[1]).resolve())
    else:
        assert check(HERE / "busy.csv.gz") == [(108, 240), (223, 240)]
        assert check(HERE / "idle.csv.gz") == [(110, 240), (216, 240)]
