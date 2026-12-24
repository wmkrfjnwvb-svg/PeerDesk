"""Supplement replay.py with the archived control and exact visible-capture checks."""
import argparse
import csv
from pathlib import Path

from replay import ARCHIVE, cases, pct, read, sha
from frame_quality import evaluate
from paired_frame_display import captures


def check(before, after, control):
    if sha(before / "frames.csv") != control["frames_sha"]:
        raise ValueError(f"{before.name} control frames differ")
    if sha(before / "phases.csv") != control["phases_sha"]:
        raise ValueError(f"{before.name} control phases differ")
    timeline, old = captures(before / "frames.csv")
    new_timeline, new = captures(after / "frames.csv")
    common = old.keys() & new.keys()
    if (not common or timeline != new_timeline
            or timeline[0]["world_hash"] != control["world_hash"]):
        raise ValueError(f"{before.name} different timeline or no matching captures")
    # Frame zero is the measurement key for a one-shot non-reference preview.
    # A real compositor may replace it before a refresh. Report its residence
    # separately without modifying the acceptance metrics or the input stream.
    held = None
    if control["group"] == "motion":
        shown = [r for r in read(after / "frames.csv") if r["event"] == "shown"]
        for current, following in zip(shown, shown[1:]):
            if current["frame_id"] == "0":
                held = int(following["at_us"]) - int(current["at_us"])
                break
    return dict(
        case=before.name, group=control["group"], matched=len(common),
        earlier=sum(new[k][0] < old[k][0] for k in common),
        later=sum(new[k][0] > old[k][0] for k in common),
        higher=sum(new[k][1] > old[k][1] for k in common),
        lower=sum(new[k][1] < old[k][1] for k in common),
        added=len(new.keys() - old.keys()), lost=len(old.keys() - new.keys()),
        preview_held_us=held,
        frames_sha=sha(after / "frames.csv"), phases_sha=sha(after / "phases.csv"),
    )


def motion_waits(folder, rows):
    # Pool the actual changes, never the per-case percentiles. As in replay.py,
    # the first picture is a separate metric, and missing responses fail there.
    waits = []
    for row in rows:
        if row["group"] == "motion":
            with (folder / row["case"] / "frames.csv").open(newline="") as stream:
                changes, _, _ = evaluate(csv.DictReader(stream))
            waits.extend(c["wait_us"] for c in changes[1:] if c["wait_us"] is not None)
    if waits:
        print(folder.name, "motion changes", len(waits),
              "p50_us", pct(waits, 50), "p95_us", pct(waits, 95))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cases", nargs="+", help="default is all 98 focus cases")
    args = parser.parse_args()
    baseline = {r["case"]: r for r in read(ARCHIVE / "evidence/baseline.csv")}
    rows = [check(args.before / k, args.after / k, baseline[k])
            for k in cases("focus", args.cases)]
    with (args.after / "captures.csv").open("w", newline="") as stream:
        writer = csv.DictWriter(stream, rows[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    failures = [r["case"] for r in rows if r["later"] or r["lower"] or r["lost"]]
    print("cases", len(rows), "failed", failures)
    for key in ("matched", "earlier", "later", "higher", "lower", "added", "lost"):
        print(key, sum(r[key] for r in rows))
    held = [r["preview_held_us"] for r in rows if r["preview_held_us"] is not None]
    if held:
        print("previews", len(held), "held_p50_us", pct(held, 50),
              "under_one_60hz_interval", sum(t * 60 < 1_000_000 for t in held))
    motion_waits(args.before, rows)
    motion_waits(args.after, rows)
    if failures:
        raise SystemExit(2)


if __name__ == "__main__":
    main()
