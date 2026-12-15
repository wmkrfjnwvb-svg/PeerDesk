"""按相同源操作对照，区分包的丢失位置、该次等待和全场最大等待。"""

import csv
import sys
from pathlib import Path

from pinpoint import CHANGE, archive, read, require

STEP = 0x9E3779B97F4A7C15


def history(rows):
    captures = {r[1]: int(r[2]) for r in rows if r[0] == "E" and int(r[11])}
    return [(int(r[2]), captures[r[1]], int(r[1])) for r in rows if r[0] == "D"]


def current(folder):
    return [
        (int(r["shown_us"]), int(r["captured_us"]), int(r["frame_id"]))
        for r in read(folder / "frames.csv")
        if r["shown_us"] != "NA"
    ]


def result(folder, tag):
    with (folder / f"{tag}.log").open(newline="", encoding="utf-8") as f:
        log = list(csv.reader(f))
    prefix = [r for r in log if r[0] == "draw" and int(r[1]) < CHANGE]
    sent = [sum(int(r[2]) == i for r in prefix) for i in (0, 1)]
    lost = [sum(int(r[2]) == i and r[5] == "true" for r in prefix) for i in (0, 1)]
    draws = 2 * sum(sent) - sum(lost)
    (cursor,) = [int(r[1]) for r in log if r[0] == "cursor"]
    require(cursor == (11 + draws * STEP) % (1 << 64), "前缀抽签数不匹配")
    shows = history(log) if tag.startswith("old") else current(folder / tag)
    shown, captured, frame = next(s for s in shows if s[1] >= CHANGE)
    fingerprint = (folder / tag / "phases.txt").read_text().split()[-1]
    trace = [r for r in log if r[0] == "draw" and CHANGE <= int(r[1]) <= shown]
    require(int(trace[0][1]) == CHANGE, "首包不在同一操作")
    stats = {
        "case": tag,
        "fingerprint": fingerprint,
        "forward": sent[0],
        "forward_loss": lost[0],
        "reverse": sent[1],
        "reverse_loss": lost[1],
        "prior_draws": draws,
        "change_us": CHANGE,
        "frame": frame,
        "captured_us": captured,
        "shown_us": shown,
        "wait_us": shown - CHANGE,
        "packets_to_display": len(trace),
    }
    return stats, prefix, trace


def run(folder, dest):
    stats, prefix, trace = {}, {}, {}
    for tag in ("old", "new", "old_with_new", "new_with_old"):
        stats[tag], prefix[tag], trace[tag] = result(folder, tag)
    require(
        stats["old"]["fingerprint"] == "aaf3eaf71f91a56d"
        and stats["new"]["fingerprint"] == "2984db1a494d986c",
        "未干预基线不同",
    )
    pairs = []
    for base, other in (("old", "new"), ("new", "old")):
        crossed = f"{other}_with_{base}"
        require(prefix[other] == prefix[crossed], "干预前事件不同")
        pos = stats[base]["prior_draws"]
        for a, b in zip(trace[base], trace[crossed], strict=True):
            require(a[1:3] + a[4:] == b[1:3] + b[4:], "时间、方向、抽签位置或结果不同")
            require((11 + pos * STEP) % (1 << 64) == int(a[4]), "随机序列不连续")
            pairs.append(
                {
                    "cursor_from": base,
                    "draw": pos + 1,
                    "at_us": a[1],
                    "from": a[2],
                    "base_bytes": a[3],
                    "other_bytes": b[3],
                    "lost": a[5],
                }
            )
            pos += 1 + int(a[5] == "false")
    archive(dest, "cursor.csv", list(stats.values()))
    archive(dest, "pairs.csv", pairs)


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
