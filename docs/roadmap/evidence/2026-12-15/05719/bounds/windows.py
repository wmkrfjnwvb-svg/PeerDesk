"""逐条复核降档计数、先后顺序、控制变量和第一份合法整帧请求。"""

import sys
from itertools import pairwise
from pathlib import Path
from types import SimpleNamespace

from exchange_draws import draws, waits
from measure import read, require, save

EDGE = 18_366_483


def changed(folder, frame):
    early = read(folder / "measures.csv")
    (i,) = [
        i
        for i, r in enumerate(early)
        if r["probe"] == "false" and r["id"] == str(frame)
    ]
    low = early[i]
    before = next(r for r in reversed(early[:i]) if r["verdict"] == "Capacity")
    with (folder / "network.csv").open() as f:
        (mode,) = [s for s in f if f",descent.mode,{frame}," in s]
    require("lows=4 " in mode or "lows=1 " in mode, "降档序列不同")
    return {
        "run": folder.name,
        "frame": frame,
        "at": low["at_us"],
        "previous": before["id"],
        "gap_us": int(low["at_us"]) - int(before["at_us"]),
        "last_sample": low["sample_bps"],
        "count": 4 if "lows=4 " in mode else 1,
        "after": low["capacity_after_bps"],
        "target": low["rate_after_bps"],
    }


def low_rate(measures):
    """离线按测量时间积分。只用于这条线路，与正式计分器的种子 4 核对。"""
    events = [(0, 700000)]
    for r in measures:
        target = int(r["rate_after_bps"])
        if events[-1][1] != target:
            events.append((int(r["at_us"]), target))
    events.append((33_000_000, 0))
    intervals = sorted(
        (rate, end - start, start) for (start, rate), (end, _) in pairwise(events)
    )
    seen = 0
    for rate, duration, start in intervals:
        seen += duration
        if seen >= 1_650_000:
            return {
                "time_p5_bps": rate,
                "interval_us": duration,
                "held_since_us": start,
            }
    raise ValueError("时间窗口不足")


def timeline(folder):
    f = read(folder / "frames.csv")
    shown = waits(SimpleNamespace(folder=folder, frames=f))
    features = read(folder / "features.csv")
    rates = sorted(int(r["rate_bps"]) for r in features)
    m = read(folder / "measures.csv")
    before = next(r for r in f if int(r["captured_us"]) == EDGE)
    visible = next(
        r for r in f if int(r["captured_us"]) >= EDGE and r["shown_us"] != "NA"
    )
    fb = read(folder / "feedback.csv")
    (ack,) = [r for r in fb if r["generated_us"] == "20500000"]
    repair = next(
        (
            r
            for r in fb
            if r["nacks"].startswith(before["frame_id"] + ":65535") and r["scheduled"]
        ),
        {},
    )
    cursor = sum(1 if r[-1] else 2 for r in draws(folder) if r[0] < EDGE)
    return {
        "run": folder.name,
        **low_rate(m),
        "cursor": cursor,
        "frame": before["frame_id"],
        "loss": before["link_lost"],
        "asked_us": repair.get("generated_us", "NA"),
        "received_us": repair.get("processed_us", "NA"),
        "operation_us": int(visible["shown_us"]) - EDGE,
        "max_wait_us": shown[-1][0],
        "settled_seq": ack["seq"],
        "settled_at": ack["processed_us"],
        "frames": len(f),
        "wait_count": len(shown),
        "p95_us": shown[len(shown) * 95 // 100][0],
        "rate_samples": len(rates),
        "p50_bps": rates[len(rates) // 2],
        "cuts_in_measures": sum(
            int(r["capacity_after_bps"]) < int(r["capacity_before_bps"]) for r in m
        ),
    }


def main():
    (
        band,
        test,
        plain,
        epoch_plain,
        exchange,
        epoch_exchange,
        swap_a,
        swap_b,
        root,
        dest,
    ) = map(Path, sys.argv[1:])
    samples = [changed(p, 189) for p in (band, test)]
    samples.extend(
        changed(p, 188) for p in (plain, epoch_plain, exchange, epoch_exchange)
    )
    require([s["count"] for s in samples] == [4, 1] * 3, "前后轮次错误")
    require([s["gap_us"] for s in samples] == [2981087] * 2 + [2797704] * 4, "时刻不符")
    for s, name in zip(
        samples,
        ("band", "generation", "plain", "epoch-band", "recheck", "epoch-exchange"),
        strict=True,
    ):
        s["run"] = name
    save(dest / "lows.csv", samples)
    cases = []
    for arm, folder in [
        ("band", band),
        ("generation", test),
        ("band-x", swap_a),
        ("generation-x", swap_b),
    ]:
        cases.append(timeline(folder) | {"run": arm})
    require([r["cursor"] for r in cases] == [7235, 7318, 7235, 7318], "原抽签位置错误")
    require(
        [r["operation_us"] for r in cases] == [208115, 28012, 27994, 208133],
        "双向交换不符",
    )
    require([r["frames"] for r in cases] == [555, 537, 536, 560], "总帧数错误")
    require([r["p95_us"] for r in cases[:2]] == [71053, 78296], "P95 错误")
    for arm, folder in (("band", band), ("trial", swap_b)):
        early = root / f"due-{arm}-18503300"
        for file in ["frames.csv", "pacing.csv", "feedback.csv"]:
            require(
                (early / file).read_bytes() == (folder / file).read_bytes(),
                "早 1 µs 干预改变结果",
            )
        due = timeline(root / f"due-{arm}-18503301")
        require(
            due["operation_us"] == 191560 and due["asked_us"] == "18503301",
            "到期时刻不同",
        )
        cases.append(due)
    require(
        [r["time_p5_bps"] // 1000 for r in cases[:2]] == [4523, 3948],
        "时间加权 P5 不同",
    )
    save(dest / "deadlines.csv", cases)


if __name__ == "__main__":
    main()
