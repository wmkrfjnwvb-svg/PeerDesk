"""复核 Wi-Fi 容量骤降时的开编、重传和每次源变化等待。仅标准库。"""
import csv
import gzip
import runpy
from bisect import bisect_left
from pathlib import Path

HERE = Path(__file__).resolve().parent
PAIR = runpy.run_path(str(HERE.parents[4] / "scripts/paired_input.py"))


def rows(name, table):
    with gzip.open(HERE / f"{name}-{table}.csv.gz", "rt") as f:
        return list(csv.DictReader(f))


def playback(name):
    with (HERE / f"{name}.csv").open() as f:
        session, = csv.DictReader(f)
    assert not session["error"]
    key = (session["world_hash"], int(session["seed"]), session["session"], "single")
    events = rows(name, "opportunities")
    ticks = [int(r["at_us"]) for r in events if r["source_changed"] == "true"]
    assert ticks == [i * 6944 for i in range(864)]
    event, = [r for r in events if r["at_us"] == "1597120" and r["source_changed"] == "true"]
    room = int(event["rate_window_bytes"]) - int(event["recent_bytes"])
    frames = rows(name, "frames")
    shown = [r for r in frames if r["shown_us"].isdigit()]
    starts = [int(r["captured_us"]) for r in shown]
    ends = [int(r["shown_us"]) for r in shown]
    assert starts == sorted(set(starts)) and ends == sorted(set(ends))
    # 捕获了目标源版本或更晚版本的首幅画面。没有实显的尾部更新保留缺失。
    waits = [ends[i] - t if i < len(ends) else None
             for t in ticks for i in [bisect_left(starts, t)]]
    assert waits[-2:] == [None, None] and None not in waits[:-2]
    feedback, = [r for r in rows(name, "feedback") if r["seq"] == "76"]
    assert feedback["processed_us"] == "1606407"
    requested = feedback["nacks"].split("|")
    scheduled = feedback["scheduled"].split("|")
    assert len(requested) == 9 and scheduled == requested[:len(scheduled)]
    assert room == 4480 and len(scheduled) == (4 if name == "shared" else 9)
    print(name, "第132帧开编", starts[131], "窗口余额", room,
          "反馈76重传数", len(scheduled), "合并等待峰值 ms", session["max_wait_ms"])
    return key, waits


if __name__ == "__main__":
    key, base = playback("current")
    for name, slower in [("first", 319), ("shared", 284)]:
        new_key, new = playback(name)
        assert key == new_key
        assert next(i * 6944 for i, (x, y) in enumerate(zip(base, new, strict=True))
                    if x != y) == 1597120
        stats = PAIR["summarize"](key, list(zip(base[1:], new[1:], strict=True)))
        assert stats["slower"] == slower and stats["pending_both"] == 2
        print(stats)
