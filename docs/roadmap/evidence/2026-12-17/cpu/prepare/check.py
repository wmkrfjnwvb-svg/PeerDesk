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


def game(binaries):
    records = rows(HERE / "game-runs.csv")
    original = rows(HERE.parent / "tables.csv")[0]
    baseline, = rows(HERE.parent / "base.csv")
    with gzip.open(HERE / "game-test.csv.gz", "rt", newline="", encoding="utf8") as stream:
        tasks = list(csv.DictReader(stream))
    assert [r["build"] for r in records] == ["before", "cached"]
    assert len(tasks) == 1426
    pairs = []
    for run in records:
        assert run["binary"] == binaries[run["build"]]
        assert run["fingerprint"] == baseline["fingerprint"]
        assert run["input"] == records[0]["input"]
        assert all(run[k] == original[k] for k in [*TABLES, "world"])
        batch = [r for r in tasks if r["run"] == run["run"]]
        assert len(batch) == 713
        assert all(r["case"] == run["build"] and r["changed"] == r["output"] == "true"
                   and int(r["convert_us"]) > 0 for r in batch)
        assert batch[-1]["at_us"] == "5995543"
        pairs.append(batch)
    left, right = pairs
    assert all(a[k] == b[k] for a, b in zip(left, right, strict=True)
               for k in ("at_us", "width", "height"))
    for key in ("convert_us", "encode_us", "total_us"):
        before, after = [[int(r[key]) for r in batch] for batch in pairs]
        for values in (before, after):
            ordered = sorted(values)
            print(key, "P50、P95、P99、合计 µs",
                  [ordered[(len(values) * p - 1) // 100] for p in (50, 95, 99)], sum(values))
        print("更快、相同、更慢", [sum((x > y) - (x < y) == k
                              for x, y in zip(before, after, strict=True)) for k in (1, 0, -1)])
    print("整场实耗 ms", [r["wall_ms"] for r in records])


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
    print("办公会话数", len(records))
    game(binaries)


if __name__ == "__main__":
    main()
