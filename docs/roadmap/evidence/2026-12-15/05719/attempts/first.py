"""比对首个准入差异与正向包前缀。把整场最长等待拆成开编前和开编后。"""

import sys
from pathlib import Path
from types import SimpleNamespace

from results import HERE, frame, read, require, save, waits


def session(folder):
    return SimpleNamespace(
        folder=folder,
        frames=read(folder / "frames.csv"),
        requests=read(folder / "opportunities.csv"),
        packets=read(folder / "pacing.csv"),
        fingerprint=(folder / "phases.txt").read_text().split()[-1],
    )


def first(a, b, field):
    for left, right in zip(a, b):
        if field(left) != field(right):
            return left, right
    raise ValueError("找不到首差")


def next_picture(trace, at):
    return min(
        int(r["shown_us"])
        for r in trace.frames
        if int(r["captured_us"]) >= at and r["shown_us"] != "NA"
    )


def maximum(t):
    wait, at, shown = waits(t)[-1]
    slot = next(r for r in t.requests if int(r["at_us"]) == at)
    encode = next(r for r in t.frames if int(r["captured_us"]) >= at)
    picture = frame(t, str(shown))
    return {
        "operation": at,
        "decision": slot["decision"],
        "capture_delay": int(encode["captured_us"]) - at,
        "trigger": picture["trigger_frame"],
        "shown": shown,
        "max_us": wait,
    }


def change(old, new, seed):
    a, b = first(old.requests, new.requests, lambda r: r["decision"])
    require(a["at_us"] == b["at_us"], "首差输入时间变化")
    at = int(a["at_us"])
    require(a["decision"] == "in_flight" and b["decision"] == "start", "首差不是准入")
    require(
        a["rate_window_bytes"] == b["rate_window_bytes"]
        and a["frame_floor_bytes"] == b["frame_floor_bytes"],
        "准入阈值变化",
    )
    limit = max(int(a["rate_window_bytes"]), int(a["frame_floor_bytes"]))
    require(
        int(a["recent_bytes"]) > limit >= int(b["recent_bytes"]), "准入两侧账目不符"
    )
    x, y = first(old.packets, new.packets, lambda r: r)
    require(int(x["at_us"]) >= at and int(y["at_us"]) >= at, "发包早于决策分歧")
    return {
        "seed": seed,
        "at_us": at,
        "source_changed": a["source_changed"],
        "charge": a["recent_bytes"],
        "limit": limit,
        "after": b["recent_bytes"],
        "old_seq": x["seq"],
        "new_seq": y["seq"],
        "old_out": x["at_us"],
        "new_out": y["at_us"],
        "old_picture_us": next_picture(old, at) - at,
        "new_picture_us": next_picture(new, at) - at,
        "old_max_us": maximum(old)["max_us"],
        **maximum(new),
    }


def run(base, data, dest):
    dest.mkdir()
    records = []
    for r in sorted(read(HERE / "bytes.csv"), key=lambda x: int(x["seed"])):
        seed = r["seed"]
        a, b = session(base / ("s" + seed)), session(data / ("s" + seed))
        require(r["fingerprint"] == b.fingerprint, "单场与批量指纹不同")
        records.append(change(a, b, seed))
    save(dest / "first.csv", records)
    if (HERE / "first.csv").is_file():
        require(read(dest / "first.csv") == read(HERE / "first.csv"), "首差不一致")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
