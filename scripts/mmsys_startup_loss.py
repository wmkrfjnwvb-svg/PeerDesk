#!/usr/bin/env python3
"""Layer transmission costs on the fixed MMSys startup budget. No pass/fail changes.

Optionally supply stderr from the same --startup-events invocation as the input metrics.
The event text identifies worlds, but does not itself identify the experimental arm.
"""
import argparse
import csv
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace

B = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("mmsys_startup_budget.py"))))
# Fixed by the pinned worlds. Sampler(seed=1, pair=0) draws 291168 -> 751 permille.
MEDIAN = 150_000
FIRST = MEDIAN * 751 // 1000
ONE_WAY = 90_000
DEADLINE = 3_000_000
END = DEADLINE - ONE_WAY


def packet_bytes(idr):
    """Original datagrams and optional RS bytes, per core/{proto,media,transport,video}."""
    frame = idr + 6
    headers = 20 + 12
    chunk = 1200 - headers - 6  # leave room for RS metadata
    count = (frame + chunk - 1) // chunk
    parity = min((count * 150 + 999) // 1000, max(0, 256 - count))
    return frame + count * headers, parity * 1200


def check_budget(path, rows):
    saved = B.indexed(path, "case", " ".join(rows[0]))
    for row in rows:
        if saved.pop(row["case"], None) != {k: str(v) for k, v in row.items()}:
            raise ValueError(f"{row['case']}: budget differs from same-arm zero-delay analysis")
    if saved:
        raise ValueError("extra cases in budget")


def read_events(path, names, flight):
    result = {name: [] for name in names}
    last = {}
    for line, text in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        match = re.fullmatch(r"(\S+) \[ *([0-9]+) ms\] 首图探测：([0-9]+)( B，起步 | → )([0-9]+) bps", text)
        if not match:
            raise ValueError(f"{path}:{line}: invalid event")
        name, at, before, kind, after = match.groups()
        start = kind != " → "
        if (name not in result or start != (name not in last)
                or not last.get(name, 0) <= int(at) <= 9999 or int(after) == 0
                or int(before) != (flight if start else result[name][-1][1])):
            raise ValueError(f"{path}:{line}: inconsistent first-flight events")
        last[name] = int(at)
        # Start is logged on feedback drain, long after encoding. Initial pace applies from FIRST.
        result[name].append((0 if start else int(at), int(after)))
    if last.keys() != result.keys():
        raise ValueError("missing first-flight events")
    return result


def paced(links, changes, start_us, end_us):
    """Fluid sensitivity only. Layout 1 drops before serialization, both queues ignored."""
    raw = expected = 0
    for i, (at, rate, loss) in enumerate(links):
        until = links[i + 1][0] * 1000 if i + 1 < len(links) else end_us
        for j, (when, pace) in enumerate(changes):
            change = changes[j + 1][0] * 1000 if j + 1 < len(changes) else end_us
            dt = max(0, min(until, change, end_us) - max(at * 1000, when * 1000, start_us))
            raw += dt * min(rate, pace)
            expected += dt * min(rate * 1000, pace * (1000 - loss))
    return raw // 8_000_000, expected // 8_000_000_000


def ideal_picture(links, size):
    """First whole microsecond of sufficient fluid service for data without RS or retries."""
    low, high = FIRST, int(B.FIXED["duration_us"]) - ONE_WAY
    if B.capacity(links, low, high) < size:
        return "NA"
    while low < high:
        mid = (low + high) // 2
        if B.capacity(links, FIRST, mid) >= size:
            high = mid
        else:
            low = mid + 1
    return low + ONE_WAY


def layers(links, data, rs, changes=None):
    service = B.capacity(links, FIRST, END)
    raw, expected = paced(links, changes, FIRST, END) if changes else ("NA", "NA")
    changes = changes or []
    reserve = END - 2 * ONE_WAY  # sensitivity to one non-overlapping feedback round
    return dict(median_encode_only_bytes=B.capacity(links, MEDIAN, DEADLINE),
                median_bytes=B.capacity(links, MEDIAN, END), seed_encode_us=FIRST,
                one_way_us=ONE_WAY, seed_bytes=service, data_bytes=data, rs_bytes=rs,
                data_margin_bytes=service - data, full_margin_bytes=service - data - rs,
                ideal_data_picture_us=ideal_picture(links, data),
                reserve_rtt_bytes=B.capacity(links, FIRST, reserve),
                paced_bytes=raw, paced_expected_bytes=expected,
                paced_expected_data_margin_bytes=expected - data if changes else "NA",
                first_increase_ms=next((t for (_, old), (t, new) in zip(changes, changes[1:])
                                        if new > old), "NA"))


def diagnose(args):
    rows = list(B.analyze(SimpleNamespace(metrics=args.metrics, manifest=args.manifest,
                                          arm=args.arm, deadline_ms=DEADLINE // 1000,
                                          encode_us=0, one_way_us=0)))
    check_budget(args.budget, rows)
    data, rs = packet_bytes(B.IDR_BYTES[args.arm])
    events = {}
    if args.events:
        events = read_events(args.events, {r["name"] for r in rows}, data + rs)
    profiles = {name: links for name, _, _, links in B.worlds(args.manifest)}
    return [dict(row, **layers(profiles[row["name"]], data, rs, events.get(row["name"]))) for row in rows]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metrics", type=Path)
    parser.add_argument("--arm", choices=B.IDR_BYTES, required=True)
    parser.add_argument("--events", type=Path)
    for key in ("manifest", "budget"):
        parser.add_argument("--" + key, type=Path, required=True)
    args = parser.parse_args()
    try:
        rows = diagnose(args)
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
    writer = csv.DictWriter(sys.stdout, rows[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    main()
