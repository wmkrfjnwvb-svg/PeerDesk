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
COUNTED = re.compile(r'\b(feedback|cc_tick|finish_frame|dispatch|submit_batch|receive_datagram|feedback_poll)=(\d+)/(\d+|NA)/(\d+|NA)\b')
ROUND_TRIP = re.compile(r'\b(quic_rtt_us|router_min_rtt_us)=(\d+|NA)\b')
CAPTURE = re.compile(
    r'输入后采集 [^\n]*?合计us=(\d{1,20})/((?:\d{1,20}/){3}\d{1,20}) '
    r'最慢同次us=((?:\d{1,20}/){3}\d{1,20})(?![\d/])'
)
CAPTURE_STAGES = ('before_wait', 'wait_ready', 'publish', 'pickup')
HEADER = ['utc_ms', 'side', 'stage', 'samples', 'avg_us', 'max_us', 'rtt_us']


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
    args = ap.parse_args()
    if not args.host and not args.controller:
        ap.error('Specify at least one side')
    rows = []
    for side, path in vars(args).items():
        if path is None:
            continue
        opener = gzip.open if path.suffix == '.gz' else open
        with opener(path, 'rt', encoding='utf-8', errors='replace') as f:
            rows.extend(observations(f, side))
    if not rows:
        raise SystemExit('No timing records. Check the build and log format.')
    writer = csv.writer(sys.stdout)
    writer.writerow(HEADER)
    writer.writerows(sorted(rows))


if __name__ == '__main__':
    main()
