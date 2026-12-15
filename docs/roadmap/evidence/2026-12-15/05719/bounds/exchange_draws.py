"""用同一操作边界的随机流位置做双向对照。只读仿真记录。"""

import csv
import sys
from pathlib import Path
from types import SimpleNamespace

from measure import HERE

sys.path.insert(0, str(HERE.parent / "causes"))
from causes import waits
from measure import read, require, save

AT = 23_433_099


def draws(path):
    with (path / "network.csv").open() as f:
        for r in csv.DictReader(f):
            if r["function"] != "sim.draw":
                continue
            info = dict(word.split("=") for word in r["detail"].split())
            yield (
                int(r["at_us"]),
                r["media_seq"],
                r["feedback_seq"],
                int(info["sample"]),
                int(info["threshold_permille"]),
                info["hit"] == "true",
            )


def aligned(u, v):
    first = next(i for i, (a, b) in enumerate(zip(u, v, strict=True)) if a != b)
    require(
        first == 932
        and u[first][1:4] == ("831", "NA", 228)
        and v[first][1:4] == ("NA", "101", 228),
        "首次发包顺序变化没有对上",
    )
    require(
        all(a[3] == b[3] for a, b in zip(u[:976], v[:976], strict=True)),
        "更早的抽签先发生了变化",
    )
    require(
        u[975][3:] == (114, 102, False)
        and v[975][3:] == (114, 134, True)
        and u[976][3] != v[976][3],
        "第 82 帧的抽签没有对上",
    )


def event(folder, trace, label, expected):
    before = [r for r in trace if r[0] < AT]
    lost = sum(r[-1] for r in before)
    offset = len(before) * 2 - lost
    require(offset == expected, "抽签位置不同")
    frames = read(folder / "frames.csv")
    (f,) = [r for r in frames if int(r["captured_us"]) == AT]
    after = next(
        r for r in frames if r["shown_us"] != "NA" and int(r["captured_us"]) >= AT
    )
    longest, start, shown = waits(SimpleNamespace(folder=folder, frames=frames))[-1]
    return {
        "case": label,
        "sent_before": len(before),
        "lost_before": lost,
        "offset": offset,
        "frame": f["frame_id"],
        "loss": f["link_lost"],
        "retry": f["retry_bytes"],
        "next_display": after["frame_id"],
        "next_display_us": int(after["shown_us"]) - AT,
        "max_wait_us": longest,
        "change_us": start,
        "displayed": shown,
    }


def main():
    old, trial, old_cross, trial_cross, out = map(Path, sys.argv[1:])
    a, b, c, d = [list(draws(p)) for p in (old, trial, old_cross, trial_cross)]
    aligned(a, b)
    for same, changed, source in ((a, c, b), (b, d, a)):
        old_prefix = [r for r in same if r[0] < AT]
        require(old_prefix == [r for r in changed if r[0] < AT], "干预前已经不同")

        def samples(trace):
            return [r[3] for r in trace if r[0] >= AT][:6]

        require(samples(changed) == samples(source), "交换的首批抽签不符")
    rows = [
        event(old, a, "band", 8430),
        event(trial, b, "band-recheck", 8131),
        event(old_cross, c, "band-x", 8430),
        event(trial_cross, d, "band-recheck-x", 8131),
    ]
    require(
        [r["max_wait_us"] for r in rows] == [163572, 183062, 171962, 180484],
        "最长等待改变",
    )
    require(
        rows[1]["next_display_us"] == 183062 and rows[3]["next_display_us"] == 29366,
        "操作可见时刻异常",
    )
    arrived = {
        int(r["seq"]): int(r["arrived_us"]) for r in read(trial / "arrivals.csv")
    }
    sent = [r for r in read(trial / "pacing.csv") if r["frame"] == "389"]
    seen = [int(r["seq"]) for r in sent if int(r["seq"]) in arrived]
    require(
        len(sent) == 10
        and seen == [3709, 3719, 3720, 3721]
        and arrived[3721] == 23616161,
        "第 389 帧补发证据不符",
    )
    save(out, rows)


if __name__ == "__main__":
    main()
