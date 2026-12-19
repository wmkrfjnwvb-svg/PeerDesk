"""Attribute each source change to the first display that covers it in H.264 batch traces."""
from argparse import ArgumentParser
from bisect import bisect_right
import csv
from pathlib import Path
import sys

from motion import index, presentations, read, trace


STAGES = ('wait_capture', 'encode', 'wait_send', 'transfer', 'decode_queue', 'decode',
          'publish', 'wait_refresh')


def split(change, frame, decode, display):
    """Disjoint intervals on the simulator clock. Packet submission overlaps transport."""
    points = (change, int(frame['captured_us']), int(frame['encoded_us']),
              int(frame['first_send_us']), int(decode['enqueued_us']), int(decode['started_us']),
              int(decode['ready_us']), int(frame['shown_us']), display)
    elapsed = [b - a for a, b in zip(points, points[1:])]
    if min(elapsed) < 0:
        raise ValueError(f'non-monotonic frame {frame["frame_id"]} at {change}: {points}')
    if elapsed[4] != int(decode['queue_us']) or elapsed[5] != int(decode['service_us']):
        raise ValueError(f'inconsistent decode clock on frame {frame["frame_id"]}')
    return dict(zip(STAGES, elapsed, strict=True))


def coverage(changes, shown, hz):
    """Report skipped changes too. Seeing a newer state does not mean seeing every source."""
    pos = 0
    for at, capture, fid, _ in presentations(shown, hz):
        through = bisect_right(changes, capture)
        while pos < through:
            yield changes[pos], fid, at, pos == through - 1
            pos += 1
    for change in changes[pos:]:
        yield change, None, None, False


def rows(root, hz):
    for world, (path, meta) in sorted(index(root).items(), key=lambda pair: pair[1][1]['name']):
        if meta['error'] or meta['codec'] != 'h264':
            raise ValueError(f'{world}: requires a successful H.264 trace')
        changes, phases, shown, decoded = trace(path)
        frames = {int(r['frame_id']): r for r in read(path / 'frames.csv')}
        opportunities = {int(r['at_us']): r for r in read(path / 'opportunities.csv')}
        ends = [end for _, _, end in phases]
        for change, fid, display, exact in coverage(changes, shown, hz):
            i = bisect_right(ends, change)
            if i >= len(phases):
                raise ValueError(f'{world}: source outside timeline')
            offer = opportunities[change]
            row = dict(case=meta['name'], world=world, phase=i+1, action=phases[i][0],
                       change_us=change, decision=offer['decision'], queued_bytes=offer['queued_bytes'],
                       recent_bytes=offer['recent_bytes'], display_hz=hz, frame_id=fid,
                       state='missing' if fid is None else 'exact' if exact else 'superseded')
            frame = frames.get(fid, {})
            row.update(payload_bytes=frame.get('payload_bytes'), qp=frame.get('qp'),
                       rate_bps=frame.get('rate_bps'), displayed_us=display,
                       response_us=None if display is None else display-change)
            intervals = {} if fid is None else split(change, frame, decoded[fid], display)
            row.update({name + '_us': intervals.get(name) for name in STAGES})
            if fid is None:
                span = None
            else:
                span = int(frame['last_send_us']) - int(frame['first_send_us'])
                if span < 0:
                    raise ValueError(f'{world}: negative send span on frame {fid}')
            row.update(send_span_overlap_us=span)
            yield row


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('--display-hz', type=int, default=60)
    args = parser.parse_args()
    if args.display_hz < 0:
        parser.error('display frequency must not be negative')
    result = list(rows(args.archive, args.display_hz))
    writer = csv.DictWriter(sys.stdout, fieldnames=list(result[0]))
    writer.writeheader()
    writer.writerows(result)
