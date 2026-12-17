"""仅复核带完成通知的单屏游戏。区分源更新、采集和屏幕实显三个时点。"""
from bisect import bisect_left, bisect_right
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
TRACE = runpy.run_path(str(HERE / "check.py"))
PAIR = runpy.run_path(str(HERE.parents[4] / "scripts/paired_input.py"))
END = TRACE["PERIOD"] * TRACE["COUNT"]


def percentiles(values):
    data = sorted(x for x in values if x is not None)
    return [data[(p * len(data) - 1) // 100] for p in (50, 95, 99, 100)]


def screen(name):
    rows = TRACE["rows"]
    summary, = rows(HERE / f"{name}.csv")
    assert not summary["error"]
    key = (summary["world_hash"], int(summary["seed"]), summary["session"], "single")
    ticks = [int(r["at_us"]) for r in rows(HERE / f"{name}-opportunities.csv.gz")
             if r["source_changed"] == "true"]
    assert ticks == list(range(0, END, TRACE["PERIOD"]))
    frames = rows(HERE / f"{name}-frames.csv.gz")
    shown = [int(f["shown_us"]) for f in frames]
    captured = [int(f["captured_us"]) for f in frames]
    assert shown == sorted(set(shown)) and shown[-1] < END
    assert all(0 <= t <= s for t, s in zip(captured, shown, strict=True))
    source = [ticks[bisect_right(ticks, t) - 1] for t in captured]
    assert source == sorted(set(source))
    # 新版本可以覆盖更早的变化，尚未追上的变化单列。
    indices = [bisect_left(source, t) for t in ticks]
    waits = [shown[i] - t if i < len(shown) else None for i, t in zip(indices, ticks, strict=True)]
    # 两次实显之间源版本固定。对 t - 源更新时间积分，首图之前单列。
    intervals = zip(shown, shown[1:] + [END], source, strict=True)
    area_twice = sum((b - a) * (a + b - 2 * stamp) for a, b, stamp in intervals)
    mean_age = area_twice / (2 * (END - shown[0]))
    ages = [s - t for s, t in zip(shown, source, strict=True)]
    print(name, "实显帧数、首图 µs", len(shown), shown[0],
          "实显时画面年龄", percentiles(ages), "变化等待", percentiles(waits[1:]),
          "时长加权画面年龄", round(mean_age, 1))
    return key, ticks, waits, mean_age


def main():
    key, ticks, a, old_age = screen("changed")
    other, updates, b, new_age = screen("elapsed")
    assert key == other and ticks == updates and a[0] == b[0]
    paired = PAIR["summarize"](key, list(zip(a[1:], b[1:], strict=True)))
    assert [paired[k] for k in ("common", "faster", "equal", "slower", "gained",
                                 "lost", "pending_both")] == [2154, 728, 734, 692, 2, 0, 3]
    assert a[:735] == b[:735]
    assert (a[735:737], b[735:737]) == ([13121, 10344], [12481, 16514])
    assert round(old_age, 1) == 15252.4 and round(new_age, 1) == 15377.0
    print(paired)


if __name__ == "__main__":
    main()
