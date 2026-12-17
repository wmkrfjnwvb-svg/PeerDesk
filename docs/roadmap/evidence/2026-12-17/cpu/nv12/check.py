"""只读逐次计时和会话摘要。并发及首份失败结果保留在各自的记录中。"""
import csv
import gzip
import math
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent


def timings(stage, frames, scale):
    with gzip.open(HERE / (stage + ".csv.gz"), "rt", encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    assert len(rows) == frames * 4
    for i, row in enumerate(rows):
        assert (int(row["frame"]), int(row["round"])) == (8 + i // 4, i % 4 + 1)
        assert int(row["new_first"]) == (int(row["frame"]) + int(row["round"])) % 2
    a, b = [[int(r[s + scale]) for r in rows] for s in ("original", "candidate")]

    def summary(times):
        ordered = sorted(times)
        p95, p99 = (ordered[math.ceil(p * len(times)) - 1] for p in (0.95, 0.99))
        return (sum(times), median(times), p95, p99, max(times))

    slower = sum(y > x for x, y in zip(a, b, strict=True))
    before, after = summary(a), summary(b)
    print(stage, scale, len(rows), "次，较慢", slower, "次")
    print("纳秒，合计 / 中位 / P95 / P99 / 最大", before, after)
    return before, after, slower


def sessions():
    with (HERE / "sessions.csv").open(encoding="utf-8") as f:
        base, draft, final = csv.DictReader(f)
    assert base["world_hash"] == "115b589e9ab387be"
    for test in (draft, final):
        assert all(test[k] == v for k, v in base.items() if k != "stage")
    print("游戏单场八张表一致，摘要除执行耗时外相同")


def main():
    for stage in ("equal", "first", "rows", "block", "single"):
        timings(stage, 24, "_ns")
    for stage in ("hw", "hw_append"):
        before, after, _ = timings(stage, 48, "_ns")
        assert before[1] < after[1]
    for scale in ("_ns", "_cpu_ns"):
        timings("zero", 72, scale)
    for stage, count in (("whole", 4), ("final", 25), ("alone", 6)):
        before, after, slower = timings(stage, 705, "_ns")
        assert slower == count
        assert all(v > w for v, w in zip(before[:4], after[:4], strict=True))
        assert (before[-1] < after[-1]) == (stage == "final")
    before, after, slower = timings("alone", 705, "_cpu_ns")
    assert slower == 4 and all(v > w for v, w in zip(before, after, strict=True))
    sessions()


if __name__ == "__main__":
    main()
