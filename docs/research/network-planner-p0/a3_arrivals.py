"""Locate where an A3 wait first crossed 200 ms on the frame that answered it."""
import argparse
import csv
from itertools import groupby
from pathlib import Path
import sys

from a3_waits import LIMIT, rows


def index(pacing, arrivals):
    sent, first, arrived, count = {}, {}, {}, {}
    for packet in pacing:
        seq = packet['seq']
        if seq in sent:
            raise ValueError('ambiguous transport sequence number')
        sent[seq] = packet
        if packet['kind'] == 'probe':
            continue
        frame = packet['frame']
        first.setdefault(frame, int(packet['at_us']))
        if packet['kind'] == 'original':
            count[frame] = count.get(frame, 0) + 1
    for event in arrivals:
        packet = sent[event['seq']]
        at = int(event['arrived_us'])
        if at < int(packet['at_us']):
            raise ValueError('packet received before dispatch')
        if packet['kind'] != 'probe':
            frame = packet['frame']
            if frame not in arrived or at < arrived[frame][0]:
                arrived[frame] = (at, packet)
    return first, arrived, count


def split(wait, frames, packets):
    start, end = int(wait['start_us']), int(wait['stop_us'])
    if end - start != int(wait['wait_us']) or end - start <= LIMIT:
        raise ValueError('unexpected freeze duration')
    ident = wait['frame_id']
    if not ident:
        return dict(crossing='phase_end')
    frame = frames[ident]
    first, arrived, count = packets
    received, winner = arrived[ident]
    sent = first[ident]
    captured = int(wait['capture_us'])
    if (int(frame['captured_us']), int(frame['first_send_us']), int(frame['shown_us'])) != (captured, sent, end):
        raise ValueError('different displayed frame')
    if not start <= captured <= sent <= int(winner['at_us']) <= received <= end:
        raise ValueError('noncausal frame timeline')
    times = [('capture', captured), ('dispatch', sent), ('arrival', received), ('display', end)]
    return dict(crossing=next(k for k, t in times if t-start > LIMIT),
                first_send_us=sent, first_arrival_us=received, first_seq=winner['seq'],
                kind=winner['kind'], winner_sent_us=winner['at_us'], originals=count[ident],
                payload_bytes=frame['payload_bytes'], retry_bytes=frame['retry_bytes'],
                parity_bytes=frame['parity_bytes'], lost=frame['link_lost'])


def collect(waits, traces):
    for key, group in groupby(waits, key=lambda w: w['world_hash']):
        folder = traces / key
        frames = {f['frame_id']: f for f in rows(folder / 'frames.csv')}
        packets = index(rows(folder / 'pacing.csv'), rows(folder / 'arrivals.csv'))
        for wait in group:
            yield dict(**wait, **split(wait, frames, packets))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('waits', type=Path)
    parser.add_argument('traces', type=Path)
    args = parser.parse_args()
    results = list(collect(rows(args.waits), args.traces))
    if not results:
        raise ValueError('no waits to attribute')
    fields = dict.fromkeys(k for row in results for k in row)
    writer = csv.DictWriter(sys.stdout, fields, lineterminator='\n')
    writer.writeheader()
    writer.writerows(results)
