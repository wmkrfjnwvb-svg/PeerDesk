"""核对第一处静默分歧之后，业务需求、实际交网、处理确认和等待分位。"""

import csv
import sys
from pathlib import Path

from line_waits import checked_row, current, read, waits


def count(folder, reference):
    captures = read(folder / "opportunities.csv")
    demand = {int(c["at_us"]): c["pending_change"] == "true" for c in captures}
    changes = [int(c["at_us"]) for c in captures if c["source_changed"] == "true"]
    evidence = current(folder)
    checked_row(evidence, reference, changes)
    _wire, shown, total, _ = evidence
    delivered = sum(demand[stamp] for _, stamp, _ in shown)
    active = sum(demand[int(f["captured_us"])] for f in read(folder / "frames.csv"))
    actual = list(waits(changes, shown))
    durations = sorted(t[0] for t in actual)
    for p in (50, 95):
        value = durations[((len(durations) - 1) * p + 99) // 100]
        if f"{value / 1000:.1f}" != reference[f"picture_latency_p{p}_ms"]:
            raise ValueError(f"等待分位不符 {folder} {p} {value}")
    return (
        {
            "published": total,
            "input_frames": active,
            "idle_frames": total - active,
            "shown": len(shown),
            "shown_input": delivered,
            "shown_idle": len(shown) - delivered,
        },
        changes,
        actual,
    )


def summary(base, trial):
    def cases(path):
        return {int(row["seed"]): row for row in read(path.with_suffix(".csv"))}

    old, new = cases(base), cases(trial)
    for seed in sorted(old):
        if old[seed]["fingerprint"] == new[seed]["fingerprint"]:
            continue
        left, changes, a = count(base / f"s{seed}", old[seed])
        right, other, b = count(trial / f"s{seed}", new[seed])
        if changes != other:
            raise ValueError("输入不一致")
        same = {r[1]: r[0] for r in a}
        diffs = [(r[1], r[0] - same[r[1]]) for r in b if r[1] in same]
        slower = sum(delta > 0 for _, delta in diffs)
        faster = sum(delta < 0 for _, delta in diffs)
        yield dict(
            seed=seed,
            **{field: right[field] - left[field] for field in left},
            waits_before=len(a),
            waits_after=len(b),
            same_start=len(diffs),
            slower=slower,
            faster=faster,
            unchanged=len(diffs) - slower - faster,
            probe_delta_B=int(new[seed]["probe_bytes"]) - int(old[seed]["probe_bytes"]),
            sent_delta_B=int(new[seed]["sent_bytes"]) - int(old[seed]["sent_bytes"]),
        )


if __name__ == "__main__":
    data = list(summary(*map(Path, sys.argv[1:])))
    writer = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)
