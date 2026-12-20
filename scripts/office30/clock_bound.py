"""Offline only. Run with Python 3.10+ and one or more world/archive directories.

Freeze the encoded frame set, original source identity and virtual service times.
Remove idle time before encoding, including any waits for feedback. Translate
the entire post-encode interval, including retry and queue time, without shortening
it. Check every assembly and decode against the specified fixed FIFO service time.
Post-encode time includes the full original decoder wait, even after shifting.
An independent earliest tick ignores collisions, so counts are ceilings only under
these frozen durations. Moving every frame together can overwrite other sources:
early_* is that projection, not an optimum, a closed-loop gain or a gate.
"""
import argparse
from bisect import bisect_left, bisect_right
import csv
from pathlib import Path
import re
import sys

import compare as c

PHASES = 16


def source(trace, cap):
    return trace.changes[bisect_right(trace.changes, cap) - 1]


def verify_decoder(trace, events, decode_us):
    """Accept only a complete FIFO picture trace with independently observed service."""
    if trace.meta["decode_clock"] != "virtual-decode=1" or decode_us <= 0:
        raise ValueError("expected virtual-decode=1 and positive service time")
    assembled, decoded = [], []
    for row in events:
        at = int(row["at_us"])
        match = re.search(r"\bassembled=(\d+)\b", row["detail"])
        if match:
            assembled.extend([at] * int(match[1]))
        if row["event"] == "decode":
            decoded.append((at, int(row["frame_id"])))
    if not decoded or decoded != [(at, fid) for at, _, fid, _ in trace.shown]:
        raise ValueError("expected one logged decode per shown frame")
    previous = 0
    for ready, (at, fid) in zip(assembled, decoded, strict=True):
        observed = at - max(previous, ready)
        if observed != decode_us:
            raise ValueError(f"frame {fid}: observed {observed} us, expected {decode_us} us")
        previous = at


def earliest(trace, frames, decode_us):
    """Keep original cap for compare.project source lookup, not as a new start time."""
    if decode_us <= 0:
        raise ValueError("expected positive decoder service time")
    original_end = encoder_end = 0
    shift = {}
    zero_cost = True
    for row in frames:
        fid, cap, end = (int(row[k]) for k in ("frame_id", "captured_us", "encoded_us"))
        if not original_end <= cap <= end:
            raise ValueError(f"invalid serial encode timeline at {fid}")
        original_end = end
        zero_cost &= end == cap
        encoder_end = max(source(trace, cap), encoder_end) + (end - cap)
        shift[fid] = (end, end - encoder_end)

    original_end = decoder_end = 0
    shown = []
    for at, cap, fid, db in trace.shown:
        end, advance = shift[fid]
        if at < max(end, original_end) + decode_us:
            raise ValueError(f"invalid serial decode timeline at {fid}")
        original_end = at
        decoder_end = max(at - advance, decoder_end + decode_us)
        shown.append((decoder_end, cap, fid, db))
    return trace._replace(shown=shown), zero_cost


def summarize(sources, start, end, original, early, ticks, captured):
    """Count distinct sources, once per action and phase. Late = visible after 100 ms."""
    # Unscheduled ready sources lost every refresh collision. Scheduled sources
    # absent from first have crossed the observation horizon, not just the action.
    selected = set(sources)
    result = dict(not_captured=len(selected - captured),
                  no_decode=len((selected & captured) - original.ready))
    for prefix, view in (("original", original), ("early", early)):
        metric = c.movement(sources, view.first, start, end)
        for key in ("new_states", "steady_window_us", "steady_eq30_us",
                    "timely_fps", "latency_p95_ms", "gap_p95_ms"):
            result[f"{prefix}_{key}"] = metric[key]
        counts = dict(
            overwritten=len((selected & view.ready) - view.scheduled),
            outside_horizon=len((selected & view.scheduled) - view.first.keys()),
            cross_action=sum(s in view.first and view.first[s][0] >= end for s in sources),
            over_deadline=sum(s in view.first and s + 100_000 < view.first[s][0] < end
                              for s in sources),
            timely_visible=sum(s in view.first and view.first[s][0] < end
                               and view.first[s][0] <= s + 100_000 for s in sources))
        if (result["not_captured"] + result["no_decode"] + sum(counts.values()) != len(sources)
                or counts["over_deadline"] + counts["timely_visible"] != metric["new_states"]):
            raise ValueError(f"{prefix}: source partition mismatch")
        result.update({f"{prefix}_{key}": value for key, value in counts.items()})

    visible = {s: original.first[s][0] for s in sources
               if s in original.first and original.first[s][0] < end}
    projected = {s: early.first[s][0] for s in sources
                 if s in early.first and early.first[s][0] < end}
    possible = {s for s, at in visible.items() if ticks[s] < at}
    result.update(possible_earlier=len(possible), cannot_advance=len(visible) - len(possible),
                  projected_earlier=sum(at < visible[s] for s, at in projected.items() if s in visible),
                  lost=len(visible.keys() - projected.keys()), gained=len(projected.keys() - visible.keys()))
    for label, limit in (("over_period", c.US / 30), ("late", 100_000)):
        delayed = {s for s, at in visible.items() if at - s > limit}
        result[label] = len(delayed)
        result[label + "_possible_earlier"] = len(delayed & possible)
        result[label + "_cannot_advance"] = len(delayed - possible)
        result[label + "_possible_on_time"] = sum(ticks[s] - s <= limit for s in delayed)
    return result


def rows(path, decode_us):
    trace = c.load(path)
    verify_decoder(trace, c.read(path / "debug.csv"), decode_us)
    early, zero = earliest(trace, c.read(path / "frames.csv"), decode_us)
    first_ready = {}
    for item in early.shown:
        first_ready.setdefault(source(trace, item[1]), item)
    for offset in range(PHASES):
        views = [c.project(t, offset, PHASES, [], 0) for t in (trace, early)]
        ticks = {s: next(c.refresh([item], offset, PHASES, [], 0))[0]
                 for s, item in first_ready.items()}
        for i, (action, start, end) in enumerate(trace.phases, 1):
            if action not in ("Scrolling", "Dragging"):
                continue
            sources = trace.changes[bisect_left(trace.changes, start):bisect_left(trace.changes, end)]
            yield dict(world=path.name, name=trace.meta["name"], phase=i, action=action,
                       start_us=start, end_us=end, display_phase=offset, sources=len(sources),
                       zero_encode_cost=int(zero), decode_us=decode_us,
                       **summarize(sources, start, end, *views, ticks, trace.captured))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path)
    parser.add_argument("--decode-us", type=int, default=4000)
    args = parser.parse_args()
    # Fail before emitting any rows if one of the requested worlds is incomplete.
    block = []
    for root in args.paths:
        single = any((root / name).is_file() for name in ("result.csv", "result.csv.gz"))
        paths = [root] if single else sorted(c.archive(root).values())
        if not paths:
            parser.error(f"{root}: no worlds")
        for path in paths:
            batch = list(rows(path, args.decode_us))
            if not batch:
                parser.error(f"{path}: no motion actions")
            block.extend(batch)
    writer = csv.DictWriter(sys.stdout, fieldnames=list(block[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(block)


if __name__ == "__main__":
    main()
