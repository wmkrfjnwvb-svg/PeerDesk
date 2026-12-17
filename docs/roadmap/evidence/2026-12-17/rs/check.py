"""核对 1440p360 同一输入的分片形状、编解码计时及完整回放摘要。"""
from pathlib import Path
import csv
import gzip
import statistics

HERE = Path(__file__).resolve().parent
TABLES = "encoder frames pacing arrivals feedback measures opportunities freshness features".split()


def read(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def session():
    original, = read(HERE.parent / "wake/original.csv")
    saved = read(HERE.parent / "cpu/tables.csv")[0]
    variants = read(HERE / "tables.csv")
    assert [v["stage"] for v in variants] == ["first", "final", "checked", "word-game"]
    for item in variants:
        assert all(item[k] == saved[k] for k in [*TABLES, "world"])
        result, = read(HERE / (item["stage"] + ".csv"))
        assert all(result[k] == v for k, v in original.items() if k != "wall_ms")
        print(item["stage"], "八表和编码记录摘要相同，程序字节", item["size"])


def packets():
    records = read(HERE / "records.csv.gz")
    frames = read(HERE.parent / "wake/original-frames.csv.gz")
    stream = read(HERE.parent / "entropy/pair.csv.gz")
    assert len(records) == 705
    ops = []
    for i, (r, f, pair) in enumerate(zip(records, frames[7:], stream, strict=True), 8):
        assert r["id"] == f["frame_id"] == pair["frame_id"] == str(i)
        assert f["captured_us"] == pair["captured_us"]
        assert r["size"] == f["payload_bytes"] == pair["baseline_bytes"]
        n, width, k, m = (int(r[key]) for key in ("size", "width", "originals", "parity"))
        assert (n + width - 1) // width == k
        assert int(f["media_bytes"]) == n + 32 * k
        assert int(f["parity_bytes"]) == (38 + width) * m
        assert n * m == int(r["ops"])
        ops.append(n * m)
    assert sum(ops) == 67_233_806 and max(ops) == ops[61 - 8] == 5_134_096
    print("705 帧发送端字节乘加", sum(ops), "第 61 帧", max(ops))


def summary(values):
    ordered = sorted(values)
    pct = [ordered[(p * len(values) - 1) // 100] / 1000 for p in (50, 95, 99, 100)]
    return [round(v, 3) for v in pct], round(sum(values) / 4e6, 3)


def trial(label):
    records = read(HERE / (label + ".csv.gz"))
    assert len(records) == 705 * 4
    for index, r in enumerate(records):
        frame = index // 4 + 8
        assert int(r["id"]) == frame and int(r["round"]) == index % 4
        assert int(r["first"]) == (frame + index) % 2
    print(label, "每步 P50、P95、P99、最长 µs，单轮合计均值 ms")
    for op in ("encode", "one", "all"):
        left, right = [[int(r[f"{side}_{op}_ns"]) for r in records] for side in ("old", "new")]
        frame = [round(statistics.median(v[212:216]) / 1000, 3) for v in (left, right)]
        slower = sum(x < y for x, y in zip(left, right, strict=True))
        print(op, summary(left), summary(right), "较慢", slower, "第 61 帧中位 µs", frame,
              "首次 µs", [left[0] / 1000, right[0] / 1000])


def cold(name, count):
    rows = read(HERE / f"start-{name}.csv.gz")
    assert len(rows) == 8 * count
    samples = read(HERE / "start-records.csv.gz")
    frames = read(HERE.parent / "wake/original-frames.csv.gz")
    assert samples[-1] == read(HERE / "records.csv.gz")[0]
    for i, (sample, frame) in enumerate(zip(samples, frames[:8], strict=True), 1):
        assert sample["id"] == frame["frame_id"] == str(i)
        assert sample["size"] == frame["payload_bytes"]
        results = rows[i - 1::8]
        assert all(r["id"] == str(i) and int(r["first"]) == (j + i) % 2
                   for j, r in enumerate(results))
        old, new = [[int(r[f"{side}_encode_ns"]) for r in results] for side in ("old", "new")]
        if i in (1, 2, 8):
            print(name, i, "首次调用各进程中位、P95，ns",
                  [(statistics.median(v), sorted(v)[(95 * len(v) - 1) // 100]) for v in (old, new)])


if __name__ == "__main__":
    session()
    packets()
    cold("repeats", 64)
    for mode in ("idle", "map", "word"):
        cold(mode, 128)
    for name in ("red", "shared", "tables", "fixed", "paired",
                 "repeat-1", "repeat-2", "repeat-3", "idle-1", "idle-2", "idle-3"):
        trial(name)
    for mode in ("map", "word"):
        for i in range(1, 4):
            trial(f"{mode}-{i}")
