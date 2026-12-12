#!/usr/bin/env python3
"""Inspect the trace example's paired frames.csv and packets.csv in simulation time.

Only classify observable arrivals. A missing arrival can also mean the visit ended.
The sender does not know these future timestamps. The breakdown dates a displayed
change, including any earlier unsuccessful capture attempts in its first interval.
"""

import argparse
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
from pathlib import Path
import sys
from typing import Optional


@dataclass(frozen=True)
class Packet:
    seq: int
    frame: int
    fragment: int
    retry: bool
    parity: bool
    sent: int
    received: Optional[int]
    size: int


def classify(sent, received, previous):
    if previous is None:
        return "unknown" if received is None else "first_observed"
    if previous < sent:
        return "arrived"
    if previous == sent or previous == received:
        return "tied"
    if received is not None and received < previous:
        return "overtook"
    return "pending"


def audit(packets):
    first = {}
    report = defaultdict(Counter)
    seen = set()
    last = 0
    for p in packets:
        if (p.seq in seen or p.sent < last or p.size < 1 or
                p.received is not None and p.received < p.sent):
            raise ValueError(f"invalid packet sequence or time at {p.seq}")
        last = p.sent
        seen.add(p.seq)
        if p.parity:
            if p.retry:
                raise ValueError("media retry cannot be a parity group")
            continue
        identity = (p.frame, p.fragment)
        if p.retry != (identity in first):
            raise ValueError(f"missing or duplicate original {identity}")
        previous = first.get(identity)
        if p.retry:
            report[p.frame][classify(p.sent, p.received, previous)] += p.size
        if previous is None or p.received is not None and p.received < previous:
            first[identity] = p.received
    return dict(report)


TIMES = ("change_us", "capture_us", "encoded_us", "first_send_us", "first_receive_us",
         "decode_queued_us", "decode_start_us", "decode_ready_us", "shown_us")


def breakdown(times):
    if len(times) != len(TIMES) or times[0] < 0:
        raise ValueError("missing change timeline or negative timestamp")
    parts = tuple(b - a for a, b in zip(times, times[1:]))
    if min(parts) < 0:
        raise ValueError(f"reversed stage times {times}")
    return parts


def boolean(value):
    if value not in ("true", "false"):
        raise ValueError("invalid boolean")
    return value == "true"


def read(path):
    with path.open(encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f, strict=True)
        keys = reader.fieldnames or []
        if len(set(keys)) != len(keys):
            raise ValueError(f"duplicate column at {path}")
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"malformed row {reader.line_num} at {path}")
            yield row


def packet_rows(path):
    for row in read(path):
        yield Packet(int(row["seq"]), int(row["frame"]), int(row["fragment"]),
                     boolean(row["retry"]), boolean(row["parity"]), int(row["sent_us"]),
                     int(row["received_us"]) if row["received_us"] else None, int(row["bytes"]))


def analyze(folder):
    packets = list(packet_rows(folder / "packets.csv"))
    if not packets:
        raise ValueError("empty packet timeline")
    retries = audit(packets)
    by_seq = {p.seq: p for p in packets}
    sent = Counter()
    received = Counter()
    for p in packets:
        sent[p.frame] += p.size
        if p.received is not None:
            received[p.frame] += p.size
    events = []
    seen = set()
    for row in read(folder / "frames.csv"):
        frame = int(row["frame"])
        if (frame in seen or sent[frame] != int(row["sent_bytes"]) or
                received[frame] != int(row["received_bytes"]) or
                sum(retries.get(frame, {}).values()) != int(row["retry_bytes"])):
            raise ValueError(f"unpaired frame or byte counts at {frame}")
        seen.add(frame)
        if not row["change_us"]:
            continue
        packet = by_seq[int(row["trigger_seq"])]
        if (packet.frame != int(row["trigger_frame"]) or
                packet.received != int(row["decode_queued_us"]) or
                packet.retry != boolean(row["trigger_retry"]) or
                packet.parity != boolean(row["trigger_parity"])):
            raise ValueError(f"unpaired trigger at {frame}")
        parts = breakdown(tuple(int(row[name]) for name in TIMES))
        events.append((sum(parts), frame, parts, packet))
    if not events or sent.keys() - seen:
        raise ValueError("missing display or frame record")
    return sorted(events, reverse=True), retries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--top", type=int, default=5)
    args = parser.parse_args()
    try:
        events, retries = analyze(args.folder)
    except (OSError, ValueError, KeyError, csv.Error) as exc:
        print(f"invalid trace: {exc}", file=sys.stderr)
        return 2
    total = Counter()
    for counts in retries.values():
        total.update(counts)
    print("retry bytes", dict(total))
    print("frame total_us capture encode pacer first_packet assembly decode_queue decode display trigger_frame trigger_seq")
    for duration, frame, parts, packet in events[:max(0, args.top)]:
        print(frame, duration, *parts, packet.frame, packet.seq, dict(retries.get(frame, {})))
    return 0


if __name__ == "__main__":
    sys.exit(main())
