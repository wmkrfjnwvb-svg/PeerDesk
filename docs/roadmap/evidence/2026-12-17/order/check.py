"""验证同一输入、同一终端画面版本和首个时序分歧。"""
from bisect import bisect_left
from pathlib import Path
import csv
import runpy

HERE = Path(__file__).resolve().parent
BASE = HERE.parent / "pressure"
PAIR = runpy.run_path(str(HERE.parents[4] / "scripts/paired_input.py"))
rows = runpy.run_path(str(HERE / "holes.py"))["table"]


def sample(name):
    folder = BASE if name == "current" else HERE
    with (folder / f"{name}.csv").open() as f:
        summary, = csv.DictReader(f)
    assert not summary["error"]
    key = (summary["world_hash"], int(summary["seed"]), summary["session"], "single")
    events = rows("opportunities", name)
    ticks = [int(r["at_us"]) for r in events if r["source_changed"] == "true"]
    assert ticks == [i * 6944 for i in range(864)]
    frames = rows("frames", name)
    displayed = [r for r in frames if r["shown_us"].isdigit()]
    starts = [int(f["captured_us"]) for f in displayed]
    ends = [int(f["shown_us"]) for f in displayed]
    assert starts == sorted(set(starts)) and ends == sorted(set(ends))
    waits = []
    for t in ticks[1:]:
        i = bisect_left(starts, t)
        waits.append(ends[i] - t if i < len(ends) else None)
    return key, frames, waits


if __name__ == "__main__":
    key, baseline, old = sample("current")
    for v in ("partial", "skew", "fit", "paired"):
        trial, frames, new = sample(v)
        assert trial == key
        changes = list(zip(old, new, strict=True))
        result = PAIR["summarize"](key, changes)
        diff = next((i + 1) * 6944 for i, (a, b) in enumerate(changes) if a != b)
        print(v, "首次等待差异 µs", diff, result)
        if v == "partial":
            assert frames[35]["shown_us"] == "589456" and baseline[35]["shown_us"] == "589295"
            t = {r["seq"]: r["arrived_us"] for r in rows("arrivals")}
            assert t["668"] == "588286" and t["667"] == "589456"
        if v == "fit":
            assert frames[151]["fps_cap"] == "144" and frames[276]["fps_cap"] == "120"
