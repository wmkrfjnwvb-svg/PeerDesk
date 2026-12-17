"""从同一次软件编码的实际耗时和独立仿真时钟核对结果。"""
import csv
import gzip
import hashlib
import math
import re
from pathlib import Path
from statistics import mean, median

ROOT = Path(__file__).resolve().parent
CLOCKS = re.compile(rb"\b(setup|first|retry|verify)_us=(\d+)")
TABLES = "encoder frames pacing arrivals feedback measures opportunities features freshness".split()


def rows(path):
    with path.open(encoding="utf8", newline="") as source:
        return list(csv.DictReader(source))


def stats(values):
    ordered = sorted(values)
    return (round(mean(ordered)), *(ordered[math.ceil(len(ordered) * p) - 1]
                                    for p in (.5, .95, .99, 1)))


def cost(folder, record):
    tag = record["test"]
    raw = gzip.decompress((folder / f"{tag}-encode.log.gz").read_bytes())
    assert hashlib.sha256(CLOCKS.sub(rb"\1_us=X", raw)).hexdigest() == record["encoder"]
    values = []
    for line in raw.splitlines():
        assert line.startswith(f"frame_id={len(values)+1} ".encode())
        timed = dict(CLOCKS.findall(line))
        assert b"first" in timed
        values.append(sum(map(int, timed.values())))
    summary, = rows(folder / f"{tag}.csv")
    assert summary["world_hash"] == record["world"]
    elapsed = summary.pop("wall_ms")
    print(tag, "编码次数、微秒均值及 P50/P95/P99/最大、累计微秒、会话运行毫秒",
          len(values), stats(values), sum(values), elapsed)
    return summary, values


def session(folder, names, count):
    ref, *others = rows(folder / "tables.csv")
    assert [r["test"] for r in [ref, *others]] == names
    baseline, old = cost(folder, ref)
    assert len(old) == count
    if folder == ROOT:
        # 原来的成本估计实验中已经冻结的明细表摘要。
        hashes = rows(ROOT.parent / "motion/next-tables.csv")
        assert len(hashes) == 8
        assert all(ref[h["table"]] == h["next"] for h in hashes)
    else:
        original = ROOT.parent / f"motion/lan-fast-1440p{folder.name}-s1/confirmed.csv"
        assert rows(original) == rows(folder / "base.csv")
        binaries = {r["test"]: r["batch"] for r in rows(ROOT / "tables.csv")}
        assert others[0]["batch"] == binaries["combined"]
    for row in others:
        assert all(row[k] == ref[k] for k in TABLES)
        trial, new = cost(folder, row)
        assert trial == baseline
        assert len(new) == len(old)
        print("耗时下降次数", sum(b < a for a, b in zip(old, new, strict=True)))
        assert all(b < a for a, b in zip(stats(old), stats(new)))


def colors():
    for tag in ("ref3", "packed-z", "final", "rerun"):
        trials = rows(ROOT / f"{tag}-rgb.csv")
        ids = [(int(r["frame"]), int(r["trial"])) for r in trials]
        assert ids == [(i, j) for i in range(69, 115) for j in range(1, 5)]
        assert all(((i+j) % 2 == 0) == (r["a_first"] == "true")
                   for (i, j), r in zip(ids, trials, strict=True))
        old, new = ([int(r[k]) for r in trials] for k in ("before_ns", "after_ns"))
        print(tag, "颜色转换纳秒", stats(old), stats(new))
        if tag in {"final", "rerun"}:
            assert stats(old)[2] > stats(new)[2]
            if tag == "final":
                assert all(b < a for a, b in zip(old, new))
            assert stats(new)[2] < 1_000_000_000 / 144
        else:
            assert stats(new)[2] > 1_000_000_000 / 144


def startup():
    folder = ROOT / "startup"
    records = rows(folder / "tables.csv")
    actual = {}
    with gzip.open(ROOT.parent / "return/base-frames.csv.gz", "rt", encoding="utf8") as source:
        frames = list(csv.DictReader(source))
    first = next(f for f in frames if float(f["luma_psnr_db"]) >= 36)
    assert first["shown_us"] == "3133440" and first["frame_id"] == "15"
    order = "base1 combined1 combined2 base2 combined3 base3 base4 combined4".split()
    assert [r["test"] for r in records] == order
    executables = {r["test"]: r["batch"] for r in rows(ROOT / "tables.csv")}
    for record in records:
        name = record["test"]
        assert record["batch"] == executables[name[:-1]]
        assert record["world"] == "e7fdfdd1dd60cbcd"
        assert all(record[k] == records[0][k] for k in TABLES)
        summary, values = cost(folder, record)
        assert len(values) == len(frames) == 27
        actual[name] = summary, values
    for i in range(1, 5):
        a, b = (actual[f"{label}{i}"] for label in ("base", "combined"))
        assert a[0] == b[0]
        assert all(x > y for x, y in zip(a[1], b[1], strict=True))
    for label in ("base", "combined"):
        runs = [actual[f"{label}{i}"][1] for i in range(1, 5)]
        print(label, "四次回放首帧、前 15 帧和 27 帧编码累计微秒的中位数",
              [median(sum(r[:n]) for r in runs) for n in (1, 15, 27)])


def preview():
    folder = ROOT / "scale"
    a, b = rows(folder / "tables.csv")
    pair = rows(ROOT / "startup/tables.csv")[1]
    assert all(a[k] == pair[k] for k in TABLES + ["world", "batch"])
    assert all(a[k] == b[k] for k in TABLES + ["world"])
    before, old = cost(folder, a)
    after, new = cost(folder, b)
    assert before == after and len(old) == len(new) == 27
    records = rows(folder / "sessions.csv")
    assert [r["build"] for r in records] == "base half half base half base base half".split()
    for test in (a, b):
        runs = [r for r in records if r["build"] == test["test"]]
        assert [r["run"] for r in runs] == list("1234")
        assert all(r["batch"] == test["batch"] and r["fingerprint"] == before["fingerprint"]
                   for r in runs)
        print(test["test"], "交错重放累计编码微秒、进程耗时毫秒",
              [median(float(r[k]) for r in runs) for k in ("encode_us", "wall_ms")])
    samples = rows(folder / "paired.csv")
    order = "before after after before after before before after".split()
    assert [(r["build"], int(r["run"]), int(r["trial"])) for r in samples] == [
        (label, i, trial) for i, label in enumerate(order, 1) for trial in range(1, 33)]
    earlier, later = ([int(r["ns"]) for r in samples if r["build"] == label]
                      for label in ("before", "after"))
    print("首幅预览缩小纳秒", stats(earlier), stats(later))
    assert all(x > y for x, y in zip(earlier, later, strict=True))


if __name__ == "__main__":
    colors()
    session(ROOT, ["base", "speed", "simd", "combined", "assembled"], 713)
    session(ROOT / "240", ["base", "combined"], 665)
    session(ROOT / "144", ["base", "combined"], 563)
    startup()
    preview()
