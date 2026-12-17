"""复核三次同源回放。传入两份单场目录时可另外核对归档中的记录。"""
import csv
import gzip
import hashlib
import io
from pathlib import Path
import runpy
import sys

HERE = Path(__file__).resolve().parent
RULES = runpy.run_path(str(HERE.parents[4] / "scripts" / "paired-compare.py"))
KEEP = ("frame_id captured_us encoded_us shown_us key width height payload_bytes qp luma_psnr_db "
        "interval_us budget_bytes media_bytes parity_bytes retry_bytes queue_dropped link_lost verdict "
        "first_send_us last_send_us").split()
VARIES = {"shown_us", "parity_bytes", "budget_bytes"}
PACKETS = "at_us seq kind frame fragment".split()


def table(folder, name):
    with (folder / (name + ".csv")).open(encoding="utf8") as stream:
        yield from csv.DictReader(stream)


def signature(folder):
    digest = hashlib.sha256()
    count = 0
    for row in table(folder, "pacing"):
        digest.update((",".join(row[k] for k in PACKETS) + "\n").encode())
        count += 1
    replies = list(table(folder, "feedback"))
    return [str(count), digest.hexdigest(), str(len(replies)), str(sum(int(row["wire_bytes"]) for row in replies))]


def extract(folder):
    return [{k: row[k] for k in KEEP} for row in table(folder, "frames")]


def quantiles(times):
    data = sorted(times)
    return [data[(len(times)*p - 1)//100] for p in [50, 95, 99, 100]]


def check(hz, before, after):
    early, savings = [], []
    for a, b in zip(before, after, strict=True):
        assert all(a[k] == b[k] for k in KEEP if k not in VARIES), a["frame_id"]
        us = int(a["shown_us"]) - int(b["shown_us"])
        delta = int(a["parity_bytes"]) - int(b["parity_bytes"])
        assert us >= 0 and delta >= 0
        if delta:
            n = (int(a["payload_bytes"]) + 1161) // 1162
            parity = (n * 150 + 999) // 1000
            assert int(a["payload_bytes"]) <= n * 1130
            assert int(a["parity_bytes"]) == 1200 * parity
            assert delta == 32 * parity
            assert int(a["encoded_us"]) - int(a["captured_us"]) >= int(a["interval_us"])
            savings.append(delta)
        if us:
            early.append(us)
    times = [[int(row["shown_us"]) for row in f] for f in (before, after)]
    gaps = [[b-a for a, b in zip(t, t[1:])] for t in times]
    latency = [[int(row["shown_us"])-int(row["captured_us"]) for row in f] for f in (before, after)]
    for arrays in [gaps, latency]:
        left, right = map(quantiles, arrays)
        assert all(a >= b for a, b in zip(left, right))
    longer = [b-a for a, b in zip(*gaps) if b > a]
    print(hz, len(before), "减少校验填充", sum(savings), "B，提前", len(early),
          "帧，间隔变长", len(longer), "处，最多", max(longer, default=0), "µs")
    return sum(savings)


def verify():
    a, b = (RULES["load_strict"](HERE / (label + ".csv")) for label in ("before", "after"))
    assert not list(RULES["regressions"](a, b))
    print("严格改善", len(list(RULES["regressions"](b, a))), "退步 0")
    with gzip.open(HERE / "frames.csv.gz", "rt") as stream:
        frames = list(csv.DictReader(stream))
    with (HERE / "delivery.csv").open() as stream:
        totals = list(csv.reader(stream))[1:]
    assert len(totals) == 2 * len(a) == 2 * len(b)
    for world in a:
        key = a[world]["world_hash"]
        hz = a[world]["name"]
        tables, packets = [], []
        for label in ("before", "after"):
            tables.append([{k: r[k] for k in KEEP} for r in frames if r["hash"] == key and r["version"] == label])
            packets.append(next(r[2:] for r in totals if r[:2] == [key, label]))
        assert packets[0] == packets[1]
        assert len(tables[0]) == int(a[world]["frames"])
        assert check(hz, *tables) == int(a[world]["sent_bytes"])-int(b[world]["sent_bytes"])
        if len(sys.argv) > 1 and sys.argv[1] == key:
            for folder, table_data, stamp in zip(sys.argv[2:], tables, packets, strict=True):
                assert extract(Path(folder)) == table_data and signature(Path(folder)) == stamp
    if len(sys.argv) > 1:
        assert any(row["world_hash"] == sys.argv[1] for row in a.values())


if __name__ == "__main__":
    verify()
