"""Distribution of observed sampling intervals at a stable reported cap."""
from collections import Counter, defaultdict
import csv
from itertools import pairwise
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from readout import write  # noqa: E402


def load(path):
    with path.open(encoding="utf-8", newline="") as source:
        return list(csv.DictReader(source))


def tally(raw, actions):
    records = defaultdict(list)
    for row in load(actions):
        records[row["version"], row["suite"], row["world"], int(row["hz"])].append(row)
    counts = Counter()
    for (version, suite, world, hz), spans in records.items():
        folder = raw / version / suite / world
        period = 1_000_000 // hz
        frames = [(int(r["captured_us"]), int(r["fps_cap"])) for r in load(folder / "frames.csv")]
        ops = {int(r["at_us"]): r for r in load(folder / "opportunities.csv")}
        for span in spans:
            a, b = int(span["start_us"]), int(span["end_us"])
            active = [(t, cap) for t, cap in frames if a <= t < b]
            for (t, cap), (next_t, after) in pairwise(active):
                if cap != after:
                    continue
                ticks, remainder = divmod(next_t - t, period)
                if not ticks or remainder:
                    raise ValueError((folder, t, next_t, hz))
                op = ops[t+period]
                counts[version, suite, hz, cap, ticks, next_t-t, op["decision"],
                       op["source_changed"], op["pacer_busy"], op["key_pending"]] += 1
    return [dict(version=v, suite=suite, hz=hz, cap_fps=cap, ticks=ticks,
                 gap_us=gap, next_tick=reason, source_changed=changed,
                 pacer_busy=busy, key_pending=key, pairs=count)
            for (v, suite, hz, cap, ticks, gap, reason, changed, busy, key), count
            in sorted(counts.items())]


if __name__ == "__main__":
    root, results = map(Path, sys.argv[1:])
    write(results / "cadence.csv", tally(root, results / "actions.csv"))
