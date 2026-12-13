#!/usr/bin/env python3
"""Read-only carry28 diagnosis on the 75 pinned layout-1 MMSys startup worlds.

Print one CSV row per world and deadline. The main bounds ignore all losses.
They can rule out delivery of this fixed payload, never establish its feasibility.
No controller inputs or changes to the existing first-picture gate.
"""
import argparse
from collections import Counter
import csv
from decimal import Decimal
from pathlib import Path
import runpy
import sys

# The pinned manifest validator, gate, and seed-1 encoding clock are shared with
# the earlier experiments. Their IDR-only sizes do not apply to this arm.
L = runpy.run_path(str(Path(__file__).with_name("mmsys_startup_loss.py")))
B, READY, DELAY = L["B"], L["FIRST"], L["ONE_WAY"]
PAYLOAD = 52_974  # carry28 frame.payload including FrameHeader, palette and background.
TICK = 1_000_000 // int(B.FIXED["requested_source_fps"])
PHASE = int(B.FIXED["duration_us"])
QUEUE, DATAGRAM, HEADER = 200_000, 1200, 20
UNITS = 8_000_000  # bps * microseconds per byte
DEADLINES = (1000, 3000)


def spans(links):
    """Apply scheduled changes at the first source-frame boundary at or after at_ms."""
    ticks = []
    for ms, rate, loss in links:
        if not 0 <= rate <= HEADER * UNITS:
            raise ValueError("rate outside the packet rounding bound")
        tick = (ms * 1000 + TICK - 1) // TICK * TICK
        ticks.append((tick, rate, loss))
    return [(a, b, rate, loss)
            for (a, rate, loss), (b, _, _) in zip(ticks, ticks[1:] + [(PHASE, 0, 0)])
            if b > a and rate]  # The pinned generator marks zero-rate spans down.


def service(periods, start, end):
    """Return no-queue fluid bytes and a conservative serialized media-byte ceiling."""
    if end <= start:
        return 0, 0
    fluid = 0
    windows = []
    for a, b, rate, _ in periods:
        if a >= end or b < start:
            continue
        # A ready encoder can send on the old link at a frame boundary before apply_due.
        left = max(start, a)
        fluid += (min(end, b) - left) * rate
        # Packets use the rate from enqueue time even if the link later slows.
        # The last admitted packet may wait the full queue and then serialize.
        right = min(end, b + QUEUE + DATAGRAM * UNITS // rate)
        windows.append((left, right, rate))
    # One serializer per direction. The 20-byte header pays for the <1 us
    # rounding per packet at every admitted rate, including sub-MTU packets.
    edges = sorted({t for a, b, _ in windows for t in (a, b)})
    upper = sum((y - x) * max((r for a, b, r in windows if a <= x < b), default=0)
                for x, y in zip(edges, edges[1:]))
    return fluid // UNITS, upper // UNITS


def reason(passed, raw, arrival):
    if passed:
        return "passed"
    if raw < PAYLOAD:
        return "raw_short"
    if arrival < PAYLOAD:
        return "time_short"
    return "investigate"


def diagnose(row, world_hash, case, periods):
    measured = {ms: B.measurement(row, "carry28", world_hash, ms) for ms in DEADLINES}
    _, missing = measured[DEADLINES[0]]
    if not missing:
        shown = int(Decimal(row["first_picture_ms"]) * 1000)
        if shown <= READY + DELAY or service(periods, READY, shown - DELAY)[1] < PAYLOAD:
            raise ValueError(f"{case}: observed arrival contradicts payload or timing assumptions")
    phase_upper = service(periods, READY, PHASE - DELAY)[1]
    assessment = "NA"
    if missing:
        assessment = "phase_short" if phase_upper < PAYLOAD else "unresolved"
    # Only 1000 permille guarantees a drop before serialization. Already queued
    # packets from the previous period may still depart during the blackout.
    outside = [period for period in periods if period[-1] < 1000]
    for deadline, (passed, _) in measured.items():
        end = deadline * 1000
        raw = service(periods, 0, end)[1]
        fluid, arrival = service(periods, READY, end - DELAY)
        peak = max((loss for a, b, _, loss in periods if a < end - DELAY and b >= READY),
                   default=0)
        yield dict(case=case, world_hash=world_hash, first_flight="carry28", deadline_ms=deadline,
                   payload_bytes=PAYLOAD, ready_us=READY, one_way_us=DELAY,
                   raw_upper_bytes=raw, fluid_bytes=fluid, arrival_upper_bytes=arrival,
                   margin_bytes=arrival - PAYLOAD, peak_loss_permille=peak,
                   outside_blackouts_upper_bytes=service(outside, READY, end - DELAY)[1],
                   missing_assessment=assessment,
                   phase_us=PHASE, phase_upper_bytes=phase_upper, missing=int(missing),
                   **{k: row[k] for k in ("frames_shown", *B.PICTURE, "session_bad")},
                   reason=reason(passed, raw, arrival))


def analyze(metrics, manifest):
    fields = [*B.FIXED, *B.PICTURE, "world_hash", "first_flight", "frames_shown", "session_bad"]
    results = B.indexed(metrics, "name", " ".join(fields))
    for name, world_hash, meta, links in B.worlds(manifest):
        if name not in results:
            raise ValueError(f"missing measurement: {name}")
        yield from diagnose(results.pop(name), world_hash, meta["case"], spans(links))
    if results:
        raise ValueError(f"extra measurements: {sorted(results)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metrics", type=Path)
    parser.add_argument("--manifest", type=Path, required=True, help="manifest beside the 75 worlds")
    args = parser.parse_args()
    try:
        rows = list(analyze(args.metrics, args.manifest))
    except (OSError, csv.Error, ValueError) as error:
        parser.error(str(error))
    out = csv.DictWriter(sys.stdout, rows[0], lineterminator="\n")
    out.writeheader()
    out.writerows(rows)
    for ms in DEADLINES:
        part = [r for r in rows if r["deadline_ms"] == ms]
        counts = Counter(r["reason"] for r in part)
        missing = sum(r["missing"] for r in part)
        print(f"deadline_ms={ms} n={len(part)} missing={missing}",
              *(f"{k}={counts[k]}" for k in ("passed", "raw_short", "time_short", "investigate")),
              file=sys.stderr)


if __name__ == "__main__":
    main()
