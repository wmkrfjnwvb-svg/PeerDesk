"""按原始严格判定复算单场，另外检查采集到显示、显示节奏和同采集时刻的亮度。"""
import csv
import gzip
import math
from collections import defaultdict
from pathlib import Path
import runpy
import statistics

HERE = Path(__file__).resolve().parent


def table(group, name):
    cases = defaultdict(list)
    with gzip.open(HERE / f"{group}-{name}.csv.gz", "rt") as stream:
        for row in csv.DictReader(stream):
            cases[row.pop("case")].append(row)
    return cases


def quantiles(values):
    items = sorted(values)
    return (statistics.median(items), *(items[math.ceil(len(items) * p) - 1] for p in (.95, .99, 1)))


def check(group, rules):
    frames, results, reports, pacing = (table(group, k) for k in ("frames", "results", "feedback", "pacing"))
    assert frames.keys() == results.keys() == reports.keys() == pacing.keys()
    base = results["reference"][0]
    baseline = {base["world_hash"]: base}
    original = {f["captured_us"]: f for f in frames["reference"]}
    print(group, "严格进/退 采集到显示、显示间隔的中位/P95/P99/最大(µs)，同采集位置的亮度进/退/平")
    for name, values in results.items():
        assert len(values) == 1 and not values[0]["error"]
        row = values[0]
        sample = {row["world_hash"]: row}
        worse = list(rules["regressions"](baseline, sample))
        better = list(rules["regressions"](sample, baseline))
        registered = frames[name]
        assert int(row["frames"]) == len(registered)
        visible = [f for f in registered if f["shown_us"] != "NA"]
        lag = [int(f["shown_us"]) - int(f["captured_us"]) for f in visible]
        display = [int(f["shown_us"]) for f in visible]
        intervals = [b - a for a, b in zip(display, display[1:])]
        assert min(lag + intervals) >= 0
        diffs = []
        for f in visible:
            old = original.get(f["captured_us"])
            if old and old["shown_us"] != "NA" and "NA" not in (f["luma_psnr_db"], old["luma_psnr_db"]):
                diffs.append(float(f["luma_psnr_db"]) - float(old["luma_psnr_db"]))
        counts = (sum(d > 0 for d in diffs), sum(d < 0 for d in diffs), diffs.count(0))
        print(name, len(better), len(worse), quantiles(lag), quantiles(intervals), counts)
        if group == "office" and name == "wake":
            assert not worse and row["retransmitted"] == "0" and row["sent_bytes"] == "469480"
            assert registered[2]["captured_us"] == "216035" and original["233331"]["qp"] == registered[2]["qp"]
            assert counts == (129, 8, 3) and quantiles(lag)[1] == 50325
        if group == "loss" and name == "retry":
            assert len(worse) == 11
            ack = next(f for f in reports[name] if f["seq"] == "235")
            assert ack["arrivals"] == "1138:NA|1139:NA|1140:10126500"
            assert registered[184]["loss_permille"] == "666"
            retry = next(r for r in pacing[name] if r["kind"] == "rtx" and r["frame"] == "184")
            assert retry["at_us"] == "10100000" and registered[183]["shown_us"] == "10126704"


if __name__ == "__main__":
    ROOT = HERE.parents[4]
    rules = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))
    for category in ("office", "loss"):
        check(category, rules)
