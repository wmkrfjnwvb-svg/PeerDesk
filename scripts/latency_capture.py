"""Join capture and response diagnostics by connection and operation.

python3 scripts/latency_capture.py [--stages] export.tar.gz [other.log.gz ...] > capture.csv

Only matched rows describe the same operation. Keep latency_ab.py as the
session-level denominator, since both sides cap per-second detail independently.
--stages appends the host stamp and actual shown frame's receiver timings.
Host durations overlap time to first packet. Never add them to controller times.
"""
import argparse
import csv
from collections import defaultdict
from pathlib import Path
import re
import sys

from latency_ab import read_logs
import latency_rx

TAG = re.compile(r"\bab_id=([a-f0-9]{8}) ab_group=([AB])\b")
HEADER = ("session group seq pairing stamp_frame shown_frame total_us "
          "wait_start_us composed_us acquired_us ready_us published_us pickup_us "
          "idle other compose_to_acquire_us acquire_to_ready_us publish_to_pickup_us").split()
STAGE_HEADER = [*HEADER, "rx_pairing", "crossing_60ms", "host_ack", *latency_rx.HEADER[7:],
                "stamp_change_us", "stamp_wait_us", "stamp_encode_us"]


def field(line, name, width):
    match = re.search(r"\b" + name + r"=([^\s]*)", line)
    if not match or not match[1]:
        return []
    rows = []
    for raw in match[1].split(","):
        cells = raw.split("/")
        if len(cells) != width or not all(re.fullmatch(r"NA|-?\d{1,20}", c) for c in cells):
            raise ValueError(f"{name} 列不完整")
        rows.append(tuple(None if c == "NA" else int(c) for c in cells))
    return rows


def difference(start, end):
    return end - start if start is not None and end is not None else None


def join(lines):
    captures, responses = defaultdict(set), defaultdict(set)
    for line in lines:
        tag = TAG.search(line)
        if not tag:
            continue
        session = tag.groups()
        for seq, *times in field(line, "capture_input_us", 9):
            if seq is None:
                raise ValueError("缺少采集序号")
            captures[session + (seq,)].add(tuple(times))
        ids = field(line, "response_ids", 3)
        if ids:
            frames = field(line, "response_frame_us", 2)
            if len(ids) != min(len(frames), 24):
                raise ValueError("响应明细数量不一致")
            for (seq, stamp, shown), (frame, total) in zip(ids, frames):
                if None in (seq, stamp, shown, total) or shown != frame:
                    raise ValueError("响应序号与交付帧不一致")
                responses[session + (seq,)].add((stamp, shown, total))
    for key in sorted(captures.keys() | responses.keys()):
        host, ctrl = captures[key], responses[key]
        if key[0] == "00000000" or len(host) > 1 or len(ctrl) > 1:
            yield [*key, "ambiguous", *([None] * (len(HEADER) - 4))]
            continue
        times = next(iter(host), (None,) * 8)
        _, composed, acquired, ready, published, pickup, _, _ = times
        pairing = "matched" if host and ctrl else "host_only" if host else "controller_only"
        if pairing == "matched" and any(t is not None and t < 0 for t in (composed, acquired, ready)):
            pairing = "pre_input_picture"
        yield [*key, pairing, *next(iter(ctrl), (None,) * 3), *times,
               difference(composed, acquired), difference(acquired, ready),
               difference(published, pickup)]


def crossing(total, before, elapsed, present):
    # Only these three intervals use a single controller clock.
    if before + elapsed + present != total:
        return "inconsistent"
    if total <= 60_000:
        return "within"
    if before > 60_000:
        return "before_packet"
    return "receive" if before + elapsed > 60_000 else "present"


def with_stages(lines):
    stages = defaultdict(set)

    def index():
        for line in lines:
            if "slowest_frame_us=" in line or "response_stages_us=" in line:
                for session, group, ack, seq, *rest in latency_rx.window(line, include_host=True):
                    stages[session, group, seq].add((ack, *rest))
            yield line

    for row in join(index()):
        session, group, seq, pairing, stamp, shown, total = row[:7]
        choices = stages.get((session, group, seq), ())
        if pairing == "ambiguous" or len(choices) > 1:
            state = "ambiguous"
        elif not choices:
            state = "missing"
        else:
            ack, frame, display, duration, before, elapsed, present, *rx = next(iter(choices))
            if (frame, display, duration) == (stamp, shown, total):
                state = "stages_only" if rx[0] == "" else "matched"
                yield [*row, state, crossing(total, before, elapsed, present),
                       ack, before, elapsed, present, *rx]
                continue
            state = "conflict"
        yield [*row, state, *([None] * (len(STAGE_HEADER) - len(row) - 1))]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stages", action="store_true", help="同时核对操作戳和实际交付帧的接收计时")
    parser.add_argument("paths", nargs="+", type=Path)
    args = parser.parse_args()
    collect = with_stages if args.stages else join
    rows = list(collect(line for path in args.paths for line in read_logs(path)))
    if not rows:
        raise SystemExit("没有带操作序号的采集或响应明细，旧版日志不能按时间猜配")
    writer = csv.writer(sys.stdout)
    writer.writerow(STAGE_HEADER if args.stages else HEADER)
    writer.writerows(rows)
