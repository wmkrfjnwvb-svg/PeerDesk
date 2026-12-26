"""Export the receiver breakdown of stamped operations, without imputing missing times.

Run python3 scripts/latency_rx.py export.tar.gz [more.log.gz ...] > receive.csv.
Each window contains at most 24 detailed responses. For full-session totals use
latency_ab.py. The decoder service time includes any descheduling inside the call.
"""
import csv
from pathlib import Path
import sys

from latency_ab import TAG, read_logs


HEADER = ('ab_id', 'group', 'ack', 'input', 'stamped_frame', 'shown_frame', 'total_us',
          'to_packet_us', 'packet_to_return_us', 'present_us', 'assembly_us',
          'queue_us', 'service_us', 'handoff_us', 'residual_us', 'details_omitted')


def records(fields, key, width):
    for item in filter(None, fields.get(key, '').split(',')):
        parts = item.split('/')
        if len(parts) != width or not all(s.isdecimal() and len(s) <= 20 for s in parts):
            raise ValueError(f'invalid {key} record')
        yield tuple(map(int, parts))


def window(line, *, include_host=False):
    tag = TAG.search(line)
    if not tag or 'response_ids=' not in line:
        return
    fields = dict(token.split('=', 1) for token in line.split() if '=' in token)
    ids = list(records(fields, 'response_ids', 3))
    if not ids:
        return
    stages = 'slowest_frame_us' if len(ids) == 1 else 'response_stages_us'
    rx = {}
    for seq, frame, *values in records(fields, 'response_rx_us', 6):
        if (seq, frame) in rx:
            raise ValueError('duplicate receiver timing')
        rx[seq, frame] = values
    for (seq, stamp, shown), stage in zip(ids, records(fields, stages, 8), strict=True):
        frame, total, before, change, wait, encode, elapsed, present = stage
        if frame != shown:
            raise ValueError('different shown frame in response stages')
        values = rx.pop((seq, shown), None)
        # Work between assembly and enqueue and timestamp granularity can leave
        # a residual. Do not redistribute it or count receiver times twice.
        extra = ['', '', '', '', ''] if values is None else [*values, elapsed - sum(values)]
        row = [*tag.groups(), seq, stamp, shown, total, before, elapsed, present,
               *extra, int(fields.get('stages_omitted', '0'))]
        if include_host:
            row.extend((change, wait, encode))
        yield row
    if rx:
        raise ValueError('receiver timing without corresponding input and shown frame')


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    out = csv.writer(sys.stdout, lineterminator='\n')
    out.writerow(HEADER)
    seen = set()
    for path in map(Path, sys.argv[1:]):
        for line in read_logs(path):
            if 'response_ids=' in line and line not in seen:
                out.writerows(window(line))
                seen.add(line)


if __name__ == '__main__':
    main()
