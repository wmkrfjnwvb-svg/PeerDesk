"""从同一次仿真的采集机会和交网记录分解等待，不改发送器。"""
from bisect import bisect_left
from collections import defaultdict
import csv
import gzip
from pathlib import Path


def records(d, name):
    with (d / (name + ".csv")).open(encoding="utf-8", newline="") as src:
        return list(csv.DictReader(src))


def timeline(opportunities):
    points = [int(r["at_us"]) for r in opportunities]
    if not points or points != sorted(set(points)):
        raise ValueError("需要连续记录的单调采集时钟")
    return points


def completion(packets, frame, encoded, shown):
    if not packets or any(t is None for _, t in packets) or shown == "NA":
        return {}
    start = min(p[0] for p in packets)
    finish = max(p[0] for p in packets)
    arrived = max(p[1] for p in packets)
    if arrived > int(shown) or int(frame["retry_bytes"]) or frame["trigger_frame"] != frame["frame_id"]:
        return {}
    return dict(wait_send=start-encoded, spread=finish-start, tail=arrived-finish, after=int(shown)-arrived)


def load(d):
    if (d / "traces").exists():
        d, = (d / "traces").glob("*")
    frames = records(d, "frames")
    opportunities = records(d, "opportunities")
    ticks = timeline(opportunities)
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in records(d, "arrivals") if r["arrived_us"] != "NA"}
    packets = defaultdict(list)
    for packet in records(d, "pacing"):
        if packet["kind"] == "original":
            packets[packet["frame"]].append((int(packet["at_us"]), arrivals.get(packet["seq"])))
    result = []
    for i, r in enumerate(frames):
        at = int(r["captured_us"])
        if r["encoded_us"] == "NA":
            continue
        end = int(r["encoded_us"])
        frame = r["frame_id"]
        shown = r["shown_us"]
        row = dict(frame=int(frame), start=at, busy=end-at)
        if i + 1 < len(frames):
            stop = int(frames[i + 1]["captured_us"])
            available = ticks[bisect_left(ticks, end)]
            if not at <= end <= available <= stop:
                raise ValueError(f"帧 {frame} 编码与采集时钟不能对齐")
            row.update(next_tick=available-end, gate=stop-available, step=stop-at)
        row.update(completion(packets[frame], r, end, shown))
        if shown != "NA":
            row["total"] = int(shown)-at
        result.append(row)
    return result


def summarize(data, lo, hi):
    part = [r for r in data if lo <= r["start"] < hi]
    cycle = [r for r in part if "step" in r and r["start"] + r["step"] < hi]
    straight = [r for r in part if "after" in r]
    for r in cycle:
        assert r["busy"] + r["next_tick"] + r["gate"] == r["step"]
    for r in straight:
        assert sum(r[k] for k in ("busy", "wait_send", "spread", "tail", "after")) == r["total"]
    def averages(rows, fields):
        return tuple(round(sum(r[k] for r in rows) / len(rows), 1) for k in fields) if rows else ()
    return (len(cycle), sum(r["gate"] == 0 for r in cycle),
            averages(cycle, ("busy", "next_tick", "gate", "step")),
            len(straight), len(part), averages(straight, ("busy", "wait_send", "spread", "tail", "after", "total")))


def archived():
    data = defaultdict(list)
    with gzip.open(Path(__file__).with_name("supply.csv.gz"), "rt", encoding="utf8", newline="") as src:
        for row in csv.DictReader(src):
            world = row.pop("world")
            data[world].append({k: int(v) for k, v in row.items() if v})
    return data


if __name__ == "__main__":
    expected = {
        "115b589e9ab387be": (373, 373, (6692.9, 1303.1, 0.0, 7996.0), 374, 374),
        "6942dffb7fee7f3c": (345, 345, (6653.5, 1956.2, 0.0, 8609.7), 346, 346),
        "7a839aca2b579462": (291, 291, (6727.0, 3510.0, 0.0, 10237.0), 292, 292),
        "9289754b22915a15": (289, 289, (6748.8, 3535.0, 0.0, 10283.8), 290, 290),
        "6c12976a8d5f60f1": (286, 283, (6760.4, 3461.4, 218.5, 10440.3), 47, 287),
        "529f13d66589675f": (178, 178, (6596.1, 10069.9, 0.0, 16666.0), 151, 179),
    }
    prior = archived()
    assert prior.keys() == expected.keys()
    for key, frames in prior.items():
        for left, right in zip(frames, frames[1:]):
            assert left["start"] + left["step"] == right["start"]
            assert min(left["busy"], left["next_tick"], left["gate"]) >= 0
        stats = summarize(frames, 3_000_000, 6_000_000)
        assert stats[:5] == expected[key]
        print(key, "周期、无额外等待、耗时分解、原片直达样本、已编码、直达耗时", stats)
    reference = prior["115b589e9ab387be"][91]
    assert reference == dict(frame=92, start=1016382, busy=7371, next_tick=960, gate=0,
                             step=8331, wait_send=0, spread=0, tail=1591, after=0, total=8962)
