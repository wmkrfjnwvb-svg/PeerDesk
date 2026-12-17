"""核对同一世界的像素准备成本、完整编码任务耗时与原明细摘要。"""
from collections import defaultdict
import csv
import gzip
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
TABLES = "encoder frames feedback arrivals measures pacing opportunities freshness features".split()


def rows(p):
    with p.open(newline="", encoding="utf8") as stream:
        return list(csv.DictReader(stream))


def session(name, runs):
    assert [r["run"] for r in runs] == list("12345678")
    a, b = (r["build"] for r in runs[:2])
    assert a != b and [r["build"] for r in runs] == [a, b, b, a, b, a, a, b]
    with gzip.open(HERE / f"{name}.csv.gz", "rt", newline="", encoding="utf8") as stream:
        tasks = list(csv.DictReader(stream))
    values = defaultdict(list)
    prior = []
    for run in runs:
        label = run["build"]
        batch = [r for r in tasks if r["run"] == run["run"]]
        assert len(batch) in (26, 27)
        assert all(r["case"] == label and r["output"] == "true" for r in batch)
        fields = ("at_us", "width", "height", "changed")
        marks = [tuple(r[k] for k in fields) for r in batch]
        assert not prior or marks == prior
        prior = marks
        assert marks[0] == ("0", "720", "450", "true")
        assert all(x[1:] == ("1440", "900", "false") for x in marks[1:])
        if label == "cached":
            assert all(int(r["convert_us"]) > 0 for r in batch[:2])
            assert all(int(r["convert_us"]) == 0 for r in batch[2:])
        times = [sum(int(r[k]) for r in batch)
                 for k in ("scale_us", "convert_us", "encode_us", "total_us")]
        values[label].append((*times, float(run["wall_ms"])))
    print(name, "编码任务数", len(prior), "缩小、转换、后端、完整任务 µs、进程 ms")
    for label, items in values.items():
        assert len(items) == 4
        print(label, [median(col) for col in zip(*items)])
    assert median(x[1] for x in values[b]) < median(x[1] for x in values[a])


def main():
    records = rows(HERE / "runs.csv")
    runs = defaultdict(list)
    by_world = {}
    binaries = {}
    old = rows(HERE.parent.parent / "decision/neighbors/startup-base.csv")
    for r in records:
        runs[r["group"]].append(r)
        assert r["binary"] == binaries.setdefault(r["build"], r["binary"])
        approved = by_world.setdefault(r["world"], r)
        assert all(r[k] == approved[k] for k in [*TABLES, "input", "fingerprint"])
        base, = [v for v in old if v["world_hash"] == r["world"]]
        assert base["fingerprint"] == r["fingerprint"]
    assert len(by_world) == 4 and len(binaries) == 3
    for name, items in runs.items():
        session(name, items)
    print("会话总数", len(records))


if __name__ == "__main__":
    main()
