"""Partition existing motion evidence. This never writes a verdict or changes a gate."""
from bisect import bisect_left, bisect_right
from collections import Counter
from pathlib import Path
import argparse
import json
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import networks as n  # noqa: E402

c = n.compare
PHASES = 16
STAGES = ("no_frame", "no_shown", "shown_after_end", "overwritten", "late_refresh", "visible")
DECISIONS = ("start", "key_pending", "in_flight", "pacer", "encoding", "cadence", "unchanged", "other")
BINS = ("under25_us", "from25to29_us", "exact30_us", "above30_us")


def classify(source, end, captured, ready, view):
    """Classify one source at one refresh offset by the first missing observation."""
    if source not in captured:
        return "no_frame"
    if source not in ready:
        return "no_shown"
    if ready[source] >= end:
        return "shown_after_end"
    if source not in view.scheduled:
        return "overwritten"
    if source not in view.first or view.first[source][0] >= end:
        return "late_refresh"
    return "visible"


def verify(row):
    n.require(row["source_offsets"] == sum(row[k] for k in STAGES), "stage total mismatch")
    n.require(row["no_frame"] == sum(row["decision_"+k] for k in DECISIONS),
              "decision total mismatch")
    n.require(row["steady_window_us"] == sum(row[k] for k in BINS), "window total mismatch")


def analyze(trace, decisions):
    ready = {}
    for at, cap, _, _ in trace.shown:
        ready.setdefault(trace.changes[bisect_right(trace.changes, cap)-1], at)
    fields = [*STAGES, *BINS, *("decision_"+k for k in DECISIONS), "steady_window_us",
              "source_offsets", "action_offsets", "short_offsets", "gap_bad_offsets"]
    totals = Counter(dict.fromkeys(fields, 0))
    for offset in range(PHASES):
        view = c.project(trace, offset, PHASES, [], 0)
        for action, start, end in trace.phases:
            if action not in ("Scrolling", "Dragging"):
                continue
            sources = trace.changes[bisect_left(trace.changes, start):bisect_left(trace.changes, end)]
            counts = Counter()
            for source in sources:
                stage = classify(source, end, trace.captured, ready, view)
                counts[stage] += 1
                if stage == "no_frame":
                    choice = decisions.get(source)
                    counts["decision_"+(choice if choice in DECISIONS else "other")] += 1
            metric = c.movement(sources, view.first, start, end)
            n.require(counts["visible"] == metric["new_states"], "new source count mismatch")
            totals.update(counts)
            totals["source_offsets"] += len(sources)
            totals["action_offsets"] += 1
            length = metric["steady_window_us"]
            if not length:
                totals["short_offsets"] += 1
                continue
            totals["steady_window_us"] += length
            totals["gap_bad_offsets"] += int(metric["steady_max_gap_us"] > c.STEADY_GAP_US)
            low, exact, high = (metric["steady_"+k+"_us"] for k in ("lt25", "eq30", "gt30"))
            totals["under25_us"] += low
            totals["from25to29_us"] += length - low - exact - high
            totals["exact30_us"] += exact
            totals["above30_us"] += high
    verify(totals)
    return totals


def batch_counts(events, sent):
    # All actions, once per received packet. No multiplication by PHASES.
    totals = dict(decoded=0, multi_release_packets=0, extra_outputs=0, rtx_extra_outputs=0)
    releases = {}
    for event in events:
        if event["event"] != "receive":
            continue
        fields = dict(item.split("=", 1) for item in event["detail"].split() if "=" in item)
        count = int(fields["decoded"])
        n.require(count >= 0, "negative decode count")
        totals["decoded"] += count
        totals["multi_release_packets"] += int(count > 1)
        if count > 1:
            seq = int(event["seq"])
            n.require(seq not in releases, "reused receive sequence for multiple outputs")
            releases[seq] = (int(event["at_us"]), count-1)
            totals["extra_outputs"] += count-1
    if releases:
        matched = set()
        for packet in sent:
            seq = int(packet["seq"])
            if seq not in releases:
                continue
            received, extra = releases[seq]
            n.require(seq not in matched and int(packet["at_us"]) <= received, "invalid release send")
            n.require(packet["kind"] in ("original", "rtx", "parity"), "invalid release packet kind")
            matched.add(seq)
            if packet["kind"] == "rtx":
                totals["rtx_extra_outputs"] += extra
        n.require(len(matched) == len(releases), "missing release send")
    return totals


def inspect(root, key, reference, side):
    path = root / reference["suite"] / key
    trace = c.load(path)
    n.require(trace.meta["name"] == reference["name"] and trace.meta["seed"] == reference["seed"],
              f"{key} identity mismatch")
    decisions = {int(r["at_us"]): r["decision"] for r in c.read(path/"opportunities.csv")
                 if r["source_changed"] == "true"}
    values = analyze(trace, decisions)
    for field, metric in (("steady_window_us", "steady_window_us"), ("exact30_us", "steady_eq30_us"),
                          ("under25_us", "steady_lt25_us")):
        n.require(values[field] == int(reference[side+"_"+metric]), f"{key} {side} {metric} differs")
    values.update(batch_counts(c.read(path/"debug.csv"), c.read(path/"pacing.csv")))
    values["shown_rows"] = len(trace.shown)
    n.require(values["decoded"] == values["extra_outputs"] + values["shown_rows"],
              f"{key} {side} receive and display records disagree")
    return values


def run(a):
    inventory = list(c.read(a.worlds))
    counts = Counter((r["suite"], r["group"]) for r in inventory)
    expected = {(s, g): total for s, groups in n.COUNTS.items() for g, total in groups.items()}
    n.require(counts == expected, "expected full original network inventory")
    n.release(a.published)
    a.repo = Path(__file__).resolve().parents[2]
    manifest = json.loads((a.candidate/"manifest.json").read_text(encoding="utf-8"))
    n.validate_identity(a, manifest)
    official = {}
    for suite in n.COUNTS:
        sources = {}
        keys = n.inventory(a, suite, sources)
        n.validate_suite(a.candidate, suite, manifest["suites"][suite], keys, sources)
        batch = n.strict.load_strict(a.candidate/(suite+".csv"))
        n.require(batch.keys() == keys.keys(), f"{suite} batch coverage mismatch")
        for key in keys:
            n.verify_candidate(a.candidate/suite/key, batch[key])
        official[suite] = keys
    offices = {r["name"]: r["file"] for r in c.read(a.published/"inputs"/"office20.csv")}
    seen = set()
    rows = []
    groups = {}
    by_rate = {}
    for ref in inventory:
        key = ref["world"]
        n.require(len(key) == 16 and all(ch in "0123456789abcdef" for ch in key)
                  and key not in seen and not ref["error"], f"{key} invalid or duplicate world")
        n.require(official[ref["suite"]].get(key) == ref["group"], f"{key} unexpected group")
        seen.add(key)
        filename = offices[ref["name"]] if ref["suite"] == "office20" else key+".world"
        world = a.candidate/"worlds"/ref["suite"]/filename
        fps, = [int(line.split()[1]) for line in world.read_text(encoding="utf-8").splitlines()
                if line.startswith("fps ")]
        for side in c.SIDES:
            values = inspect(getattr(a, side), key, ref, side)
            rows.append(dict(group=ref["group"], world=key, name=ref["name"], fps=fps, side=side,
                             **values))
            by_rate.setdefault((ref["group"], fps, side), Counter()).update(values)
            groups.setdefault((ref["group"], side), Counter()).update(values)
    a.out.mkdir(parents=True, exist_ok=False)
    n.write(a.out/"stages.csv", rows)
    n.write(a.out/"stage_rates.csv", [dict(group=g, fps=fps, side=s, **v)
                                      for (g, fps, s), v in by_rate.items()])
    n.write(a.out/"stage_groups.csv", [dict(group=g, side=s, **v) for (g, s), v in groups.items()])
    print(f"{len(seen)} worlds, {len(rows)} sides, {PHASES} refresh phases, diagnostic only")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True)
    for arg in ("baseline", "candidate", "worlds", "out", "inputs", "published"):
        parser.add_argument("--"+arg, type=Path, required=True)
    run(parser.parse_args())
