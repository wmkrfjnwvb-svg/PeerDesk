"""Extract numeric office events from the text logs in an already indexed archive set."""
import argparse
import csv
import os
from datetime import datetime
from pathlib import Path
import re

FIELDS = {
    'office_motion_step': 'frame from to fit cpu bytes budget slice_qp measured task_us encode_us '
                          'task_mean_us decode_mean_us decoder_queue_us interval_us flight_before_bytes '
                          'feedback_age_us net_queue_us loss_permille',
    'office_delivery_pace': 'frame dispatch_bps flight_bytes',
    'office_delivery_burst': 'frame normal_bps dispatch_bps sample_frame sample_bps sample_age_us '
                             'train_packets send_us arrival_us train_batches queue_us flight_bytes',
    'office_startup_qp': 'frame input_at_us planned requested target_bytes limit_bytes headroom_bytes',
    'office_delayed_change': 'frame input_at_us source_gap_us previous_bytes target_bytes limit_bytes '
                             'planned adjusted',
    'office_hw_output': 'frame input_frame input_at_us key planned asked slice_qp bytes',
}
COLUMNS = list(dict.fromkeys(' '.join(FIELDS.values()).split()))
TIME = '%Y-%m-%d %H:%M:%S.%fZ'


def metric(raw):
    if raw in ('true', 'false'):
        return int(raw == 'true')
    if raw == 'None':
        return ''
    if raw.startswith('Some(') and raw.endswith(')'):
        raw = raw[5:-1]
    if re.fullmatch('[0-9]{1,20}', raw) and int(raw) < 2**64:
        return int(raw)
    raise ValueError('unexpected numeric value')


def events(data):
    origin = None
    for line_no, line in enumerate(data.splitlines(), 1):
        if b'office_' not in line or b'stats: ' not in line:
            continue
        text = line.decode('utf-8', errors='replace')
        body = text.split('stats: ', 1)[1].removeprefix('决定 ')
        name, _, tail = body.partition(' ')
        if name not in FIELDS:
            continue
        fields = FIELDS[name].split()
        values = {}
        incomplete = False
        for chunk in tail.split():
            key, _, raw = chunk.partition('=')
            if key not in fields:
                continue
            if key in values:
                incomplete = True
                values[key] = ''
                continue
            try:
                values[key] = metric(raw)
            except ValueError:
                incomplete = True
                values[key] = ''
        # A redacted or truncated line must not silently turn into frame zero.
        incomplete |= len(values) != len(fields) or values.get('frame', '') == ''
        elapsed = ''
        try:
            stamp = datetime.strptime(text[:24], TIME)
        except ValueError:
            incomplete = True
        else:
            if origin is None:
                origin = stamp
            elapsed = round((stamp-origin).total_seconds()*1000)
        yield dict(line=line_no, elapsed_ms=elapsed, event=name, incomplete=int(incomplete), **values)


def write(rows, output):
    writer = csv.DictWriter(output, fieldnames=['log', 'line', 'elapsed_ms', 'event', 'incomplete', *COLUMNS],
                            lineterminator='\n')
    writer.writeheader()
    for row, data in rows:
        if not re.fullmatch('L[0-9]+', row['id']):
            raise ValueError('expected a local log index')
        for event in events(data):
            writer.writerow(dict(log=row['id'], **event))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archives', type=Path)
    parser.add_argument('index_directory', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    os.environ['PEER_REPLAY_INPUT'] = str(args.archives)
    os.environ['PEER_REPLAY_DIR'] = str(args.index_directory)
    from ingest import logs
    with args.output.open('x', encoding='utf-8', newline='') as out:
        write(logs(), out)
