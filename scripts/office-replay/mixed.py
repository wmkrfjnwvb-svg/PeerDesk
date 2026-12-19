"""Supplement series.csv.gz with isolated, unpaired mixed-log observations.
Each series ID denotes one observation at elapsed_ms=0. Never replay as a trace.
Use python3 -B mixed.py --index for the separate private CSV index on stdout.
The index contains only the new number, local log number and 1-based line.
"""
import argparse
import csv
import gzip
import io
import os
import re
import sys
from collections import Counter
from datetime import datetime

from ingest import ROOT, logs, require
from series import RX, TX


def samples():
    for row, data in logs():
        role = row['role']
        start = last = None
        for number, line in enumerate(data.splitlines(), 1):
            if b'stats: ' not in line:
                continue
            text = line.decode('utf8', 'replace')
            stat = text.split('stats: ', 1)[1]
            if not stat.startswith(('发送 帧 ', '接收 帧 ')):
                continue
            side = int(stat.startswith('接收'))
            if role and side != int(role == 'controller'):
                continue
            match = (RX if side else TX).match(stat)
            require(match and re.fullmatch(r'\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{3}Z', text[:24]))
            stamp = datetime.strptime(text[:24], '%Y-%m-%d %H:%M:%S.%fZ')
            if role and last is not None and stamp <= last:
                continue
            last = stamp
            start = start or stamp
            values = tuple(map(int, match.groups()))
            if side:
                frames, video, gap, rtt = values
                values = frames, video, '', '', '', rtt, gap
            else:
                values += ('',)
            yield role, row['id'], number, stamp, round((stamp-start).total_seconds()*1000), (side, *values)


def collect():
    with (ROOT/'series_private.csv').open() as src:
        ids = {r['log']:int(r['series']) for r in csv.DictReader(src)}
    known, candidates = set(), []
    with gzip.open(ROOT/'series.csv.gz', 'rt') as src:
        reader = csv.reader(src)
        header = next(reader)
        for role, log, line, stamp, elapsed, values in samples():
            if role:
                require(next(reader, None) == list(map(str, (ids[log], elapsed, *values))))
                known.add((stamp, values))
            else:
                candidates.append((log, line, stamp, values))
        require(next(reader, None) is None)
    extra = {}
    counts = Counter()
    for log, line, stamp, values in candidates:
        key = stamp, values
        if key in known:
            counts['covered'] += 1
        elif key in extra:
            counts['repeated'] += 1
        else:
            extra[key] = (log, line)
            counts['rx' if values[0] else 'tx'] += 1
    rows, index = [], []
    for i, ((_, values), origin) in enumerate(extra.items(), max(ids.values())+1):
        rows.append((i, 0, *values))
        index.append((i, *origin))
    print('mixed', len(candidates), 'additional', len(rows), dict(counts), file=sys.stderr)
    return header, rows, index


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--index', action='store_true')
    args = parser.parse_args()
    os.umask(0o077)
    header, rows, index = collect()
    data = io.StringIO()
    csv.writer(data, lineterminator='\n').writerows([header, *rows])
    path = ROOT/'mixed.csv.gz'
    if args.index:
        require(gzip.decompress(path.read_bytes()) == data.getvalue().encode())
        csv.writer(sys.stdout, lineterminator='\n').writerows([('series','log','line'), *index])
    else:
        buf = io.BytesIO()
        with gzip.GzipFile(filename='', fileobj=buf, mode='wb', mtime=0) as writer:
            writer.write(data.getvalue().encode())
        path.write_bytes(buf.getvalue())


if __name__ == '__main__':
    main()
