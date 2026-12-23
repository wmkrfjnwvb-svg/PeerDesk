#!/usr/bin/env python3
"""Extract capture, local stage and router timing, omitting all other log data."""
import argparse
import csv
from datetime import datetime
import gzip
from pathlib import Path
import re
import sys

STAMP = re.compile(r'^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)?)Z\s')
COUNTED = re.compile(
    r'\b(feedback|cc_tick|finish_frame|dispatch|submit_batch|receive_datagram|feedback_poll|'
    r'receive_single_ready|receive_large_ready)=(\d+)/(\d+|NA)/(\d+|NA)\b'
)
ROUND_TRIP = re.compile(r'\b(quic_rtt_us|router_min_rtt_us)=(\d+|NA)\b')
CAPTURE = re.compile(
    r'输入后采集 [^\n]*?合计us=(\d{1,20})/((?:\d{1,20}/){3}\d{1,20}) '
    r'最慢同次us=((?:\d{1,20}/){3}\d{1,20})(?![\d/])'
)
CAPTURE_STAGES = ('before_wait', 'wait_ready', 'publish', 'pickup')
BURST = re.compile(
    r'大帧发送缓冲 frame=(\d{1,10}) payload_bytes=(\d{1,10}) first_us=(\d{1,20}) '
    r'pacer_us=(\d{1,20}) submit_us=(\d{1,20}) before_bytes=(\d{1,10}) after_bytes=(\d{1,10}) '
    r'next=(?:NA|(\d{1,10})/(\d{1,7})/(\d{1,10}))(?=\s|$)'
)
BURST_HEADER = ['utc_ms', 'frame', 'payload_bytes', 'first_us', 'pacer_us', 'submit_us',
                'before_bytes', 'after_bytes', 'next_frame', 'next_gap_us', 'next_before_bytes']
PACKETIZATION = re.compile(
    r' finish_ns=(\d{1,20}) data_parts=(\d{1,5}) parity_parts=(\d{1,5}) fec=(rs|xor)(?=\s|$)'
)
PACKETIZATION_HEADER = BURST_HEADER + ['finish_ns', 'data_parts', 'parity_parts', 'fec']
PROBE = re.compile(
    r'探测交网 group=(\d{1,10}) target_bps=(\d{1,20}) packets=(\d{1,10}) '
    r'first_us=(\d{1,20}) last_us=(\d{1,20}) queued_first=(\d{1,20}) queued_last=(\d{1,20}) '
    r'with_credit=(\d{1,10}) ready=(?:NA|(\d{1,10})/(\d{1,20})) '
    r'next=(?:NA|(\d{1,10})/(\d{1,5})/(\d{1,20}))(?=\s|$)'
)
PROBE_HEADER = ['utc_ms', 'group', 'target_bps', 'packets', 'first_us', 'last_us',
                'queued_first', 'queued_last', 'with_credit', 'ready_frame', 'ready_us',
                'next_frame', 'next_index', 'next_us']
ADMISSION = re.compile(
    r'画面变化待编 count=(\d{1,20}) sum_us=(\d{1,20}) merged=(\d{1,20}) frame=(\d{1,10}) '
    r'first_us=(\d{1,20}) latest_us=(\d{1,20}) slow_us=(\d{1,20}) slow_merged=(\d{1,20}) '
    r'gates_us=((?:\d{1,20}/){6}\d{1,20})(?=\s|$)'
)
ADMISSION_HEADER = ['utc_ms', 'count', 'sum_us', 'merged', 'frame', 'first_us', 'latest_us',
                    'slow_us', 'slow_merged', 'local_us', 'encoder_busy_us', 'cadence_us',
                    'decoder_gate_us', 'reference_us', 'inflight_us', 'pacer_us']
GAPS = re.compile(
    r'原片间隔 count=(\d{1,20}) over_tick=(\d{1,20}) frame=(\d{1,10}) index=(\d{1,5}) '
    r'at_us=(\d{1,20}) gap_us=(\d{1,20}) same_batch=([01]) between_us=(\d{1,20}) '
    r'due_us=(NA|\d{1,20}) input_us=(\d{1,20}) pickup_us=(\d{1,20}) other=(\d{1,20})(?=\s|$)'
)
GAP_HEADER = ['utc_ms', 'count', 'over_tick', 'frame', 'index', 'at_us', 'gap_us',
              'same_batch', 'between_us', 'due_us', 'input_us', 'pickup_us', 'other']
HEADER = ['utc_ms', 'side', 'stage', 'samples', 'avg_us', 'max_us', 'rtt_us']


def probe_windows(lines, side):
    """A single probe train, with optional frame and fragment observations."""
    if side != 'host':
        return
    for line in lines:
        stamp = STAMP.match(line)
        if not stamp or 'stats:' not in line:
            continue
        record = PROBE.search(line)
        if not record:
            continue
        fields = [int(v) if v is not None else '' for v in record.groups()]
        group, rate, packets, first, last, _, _, credit, ready, at, frame, index, sent = fields
        if (not group or not rate or not packets or first > last or credit > packets
                or (ready != '' and (not ready or not first <= at <= last))
                or (frame != '' and (not frame or index >= 65535 or not last <= sent <= last + 1_000_000))):
            continue
        when = datetime.fromisoformat(stamp[1] + '+00:00')
        yield (int(round(when.timestamp() * 1000)), *fields)


def fragment_windows(lines, side):
    """The worst gap within a frame, including time spent processing other work."""
    if side != 'host':
        return
    for line in lines:
        stamp = STAMP.match(line)
        if not stamp or 'stats:' not in line:
            continue
        record = GAPS.search(line)
        if not record:
            continue
        fields = [int(v) if v != 'NA' else '' for v in record.groups()]
        count, over, frame, index, _, gap, same, between, due, inputs, pickup, other = fields
        if (not count or over > count or not frame or index >= 65535
                or not inputs + pickup <= between <= gap or (same and between)
                or ((same or other) and due != '')):
            continue
        when = datetime.fromisoformat(stamp[1] + '+00:00')
        yield (int(round(when.timestamp() * 1000)), *fields)


def admission_windows(lines, side):
    if side != 'host':
        return
    for line in lines:
        stamp = STAMP.match(line)
        if not stamp or 'stats:' not in line:
            continue
        record = ADMISSION.search(line)
        if not record:
            continue
        fields = list(map(int, record.groups()[:-1]))
        count, total, merged, frame, first, latest, slow, slow_merged = fields
        parts = list(map(int, record[9].split('/')))
        if (not count or not frame or not slow <= total <= count * slow
                or not first <= latest <= first + slow or slow_merged > merged
                or (not slow_merged and latest != first) or sum(parts) != slow
                or (count == 1 and merged != slow_merged)):
            continue
        when = datetime.fromisoformat(stamp[1] + '+00:00')
        yield (int(round(when.timestamp() * 1000)), *fields, *parts)


def large_frames(lines, side, *, packetization=False):
    if side != 'host':
        return
    for line in lines:
        stamp = STAMP.match(line)
        if not stamp or 'stats:' not in line:
            continue
        record = BURST.search(line)
        if not record:
            continue
        when = datetime.fromisoformat(stamp[1] + '+00:00')
        row = [int(v) if v is not None else '' for v in record.groups()]
        if (row[0] == 0 or row[1] < 100_000
                or (row[7] != '' and (row[7] == 0 or row[8] > 1_000_000))):
            continue
        if packetization:
            detail = PACKETIZATION.match(line, record.end())
            if not detail:
                continue
            finish, data, parity = map(int, detail.groups()[:3])
            fec = detail[4]
            if (finish >= 2**64 or not 1 <= data <= 65535 or parity > data
                    or (fec == 'rs' and parity and data + parity > 256)):
                continue
            row.extend((finish, data, parity, fec))
        yield (int(round(when.timestamp() * 1000)), *row)


def packetization_windows(lines, side):
    yield from large_frames(lines, side, packetization=True)


def observations(lines, side):
    for line in lines:
        match = STAMP.match(line)
        if not match or 'stats:' not in line:
            continue
        when = datetime.fromisoformat(match[1] + '+00:00')
        ts = int(round(when.timestamp() * 1000))
        # The four durations in the slow sample belong to one observation.
        # No individual per-stage maximum is defined by this log format.
        capture = CAPTURE.search(line) if side == 'host' else None
        if capture:
            n = int(capture[1])
            sums = list(map(int, capture[2].split('/')))
            worst = list(map(int, capture[3].split('/')))
            if n and all(s >= w for s, w in zip(sums, worst)) and sum(sums) <= n * sum(worst):
                yield ts, side, 'capture_total', n, sum(sums) / n, sum(worst), ''
                for stage, total, slow in zip(CAPTURE_STAGES, sums, worst):
                    yield ts, side, 'capture_' + stage, n, total / n, '', ''
                    yield ts, side, 'slowest_capture_' + stage, 1, slow, '', ''
        for metric, value in ROUND_TRIP.findall(line):
            yield ts, side, metric, int(value != 'NA'), '', '', '' if value == 'NA' else int(value)
        for stage, count, avg, peak in COUNTED.findall(line):
            if not int(count) or 'NA' in (avg, peak):
                yield ts, side, stage, 0, '', '', ''
            else:
                yield ts, side, stage, int(count), int(avg) / 1000, int(peak) / 1000, ''


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--host', type=Path, help='host .log or .log.gz')
    ap.add_argument('--controller', type=Path, help='controller .log or .log.gz')
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument('--large-frames', action='store_true', help='extract host QUIC queue observations by frame')
    mode.add_argument('--packetization', action='store_true', help='extract host large-frame preparation times and FEC counts')
    mode.add_argument('--admission', action='store_true', help='extract host change-to-encoder waits')
    mode.add_argument('--fragment-gaps', action='store_true', help='extract host inter-fragment waits')
    mode.add_argument('--probe-trains', action='store_true', help='extract probe and media timing at QUIC submission')
    args = ap.parse_args()
    if (args.large_frames or args.packetization or args.admission or args.fragment_gaps
            or args.probe_trains) and (not args.host or args.controller):
        ap.error('The selected mode requires --host alone')
    if not args.host and not args.controller:
        ap.error('Specify at least one side')
    rows = []
    extract, header = observations, HEADER
    if args.large_frames:
        extract, header = large_frames, BURST_HEADER
    elif args.packetization:
        extract, header = packetization_windows, PACKETIZATION_HEADER
    elif args.admission:
        extract, header = admission_windows, ADMISSION_HEADER
    elif args.fragment_gaps:
        extract, header = fragment_windows, GAP_HEADER
    elif args.probe_trains:
        extract, header = probe_windows, PROBE_HEADER
    for side, path in [('host', args.host), ('controller', args.controller)]:
        if path is None:
            continue
        opener = gzip.open if path.suffix == '.gz' else open
        with opener(path, 'rt', encoding='utf-8', errors='replace') as f:
            rows.extend(extract(f, side))
    if not rows:
        raise SystemExit('No timing records. Check the build and log format.')
    writer = csv.writer(sys.stdout)
    writer.writerow(header)
    writer.writerows(sorted(rows) if extract is observations else rows)


if __name__ == '__main__':
    main()
