"""Paired evaluation of PeerDesk H.264 batch trace directories. See README.md."""
import argparse
from bisect import bisect_left, bisect_right
from collections import Counter
import csv
import gzip
from itertools import groupby
from math import ceil, isfinite
from pathlib import Path
from statistics import fmean
import sys
from typing import NamedTuple

SECOND = 1_000_000


class Frame(NamedTuple):
    shown: int
    db: float
    pixels: int
    edge: float | None


def read(path):
    if not path.exists() and path.with_suffix('.csv.gz').is_file():
        path = path.with_suffix('.csv.gz')
    opener = gzip.open if path.suffix == '.gz' else open
    with opener(path, 'rt', encoding='utf-8-sig', newline='') as f:
        yield from csv.DictReader(f)


def index(root):
    result = {}
    for path in sorted((root / 'traces').glob('*/result.csv')):
        meta, = read(path)
        key = meta['world_hash']
        if key in result or not key:
            raise ValueError(f'{path}: ambiguous world')
        result[key] = (path.parent, meta)
    if not result:
        raise ValueError(f'{root}: no traces/*/result.csv')
    return result


def presentations(shown, hz, phase=0, steps=1):
    """Apply a latest-frame-wins clock offset by phase/steps of a display period."""
    if steps < 1 or not 0 <= phase < steps or hz < 0 or (not hz and steps > 1):
        raise ValueError('invalid display phase')
    denominator = hz * steps
    pending = None
    slot = None
    for t, capture, fid, db in sorted(shown):
        # Find the first tick >= t. Offset the rational clock, not rounded timestamps.
        tick = -((phase * SECOND - t * denominator) // (SECOND * steps)) if hz else t
        # Round the physical instant up to the next representable microsecond.
        at = ((tick * steps + phase) * SECOND + denominator - 1) // denominator if hz else t
        if pending is not None and tick != slot:
            yield pending
        slot = tick
        pending = (at, capture, fid, db)
    if pending is not None:
        yield pending


def trace(path):
    changes = [int(r['at_us']) for r in read(path / 'opportunities.csv')
               if r['source_changed'] == 'true' or int(r['at_us']) == 0]
    if not changes or changes[0] != 0 or changes != sorted(set(changes)):
        raise ValueError(f'{path}: invalid change timeline')
    phases = []
    labels = [s.split()[:2] for s in (path / 'phases.txt').read_text().splitlines()
              if s and s[0].isdigit()]
    start = 0
    for i, ((ms, name), row) in enumerate(zip(labels, read(path / 'freshness.csv'), strict=True), 1):
        end = int(row['end_us'])
        if (int(ms) != start // 1000 or int(row['phase']) != i or end <= start
                or int(row['current_source']) != bisect_left(changes, end)):
            raise ValueError(f'{path}: phase {i} source or time mismatch')
        if row['captured_us'].isdigit() and int(row['captured_source']) != bisect_right(
                changes, int(row['captured_us'])):
            raise ValueError(f'{path}: inconsistent captured_source')
        phases.append((name, start, end))
        start = end

    if not phases:
        raise ValueError(f'{path}: missing phase timeline')
    decoded = {}
    for row in read(path / 'decode.csv'):
        if row['shown'] != 'true':
            continue
        fid = int(row['frame_id'])
        if row['completed'] != 'true' or fid in decoded:
            raise ValueError(f'{path}: bad display {fid}')
        decoded[fid] = row

    shown = []
    seen = set()
    for row in read(path / 'frames.csv'):
        if row['shown_us'] == 'NA':
            continue
        fid = int(row['frame_id'])
        t, capture = int(row['shown_us']), int(row['captured_us'])
        db = float(row['luma_psnr_db'])
        if (fid in seen or fid not in decoded or capture < 0 or t < capture
                or not isfinite(db)):
            raise ValueError(f'{path}: invalid frame {fid}')
        seen.add(fid)
        shown.append((t, capture, fid, db))
    if seen != decoded.keys():
        raise ValueError(f'{path}: unmatched displays')

    return changes, phases, shown, decoded


def project(data, hz, phase=0, steps=1):
    changes, _, shown, decoded = data
    frames = {}
    latest = -1
    projected = presentations(shown, hz) if steps == 1 else presentations(shown, hz, phase, steps)
    for t, capture, fid, db in projected:
        source = bisect_right(changes, capture) - 1
        if source <= latest:
            continue
        latest = source
        d = decoded[fid]
        pixels = int(d['edge_pixels']) if d['edge_pixels'] != 'NA' else 0
        edge = int(d['edge_squared_error']) / pixels if pixels else None
        frames[changes[source]] = Frame(t, db, pixels, edge)
    return frames


def load(path, hz):
    data = trace(path)
    return data[0], data[1], project(data, hz)


def segments(phases):
    for i, (name, start, end) in enumerate(phases, 1):
        yield 'phase', str(i), name, start, end

    def kind(item):
        action = item[1][0]
        if action in ('Scrolling', 'Dragging'):
            return 'motion'
        if action in ('Maximizing', 'Minimizing'):
            return 'switch'
        return None

    for name, group in groupby(enumerate(phases, 1), key=kind):
        rows = list(group)
        if name:
            yield 'run', f'{rows[0][0]}-{rows[-1][0]}', name, rows[0][1][1], rows[-1][1][2]


def windows(times, start, end):
    """Exact histogram for every integer microsecond window start, [s,s+1s)."""
    stop = end - SECOND + 1
    if stop <= start:
        return dict(win_min=None, win_max=None, win_lt25_pct=None, win25_30_pct=None,
                    win_gt30_pct=None)
    delta = Counter({start: 0, stop: 0})
    for t in times:
        delta[max(start, t - SECOND + 1)] += 1
        delta[min(stop, t + 1)] -= 1
    hist = Counter()
    prev, count = start, 0
    for x in sorted(delta):
        if x > prev:
            hist[count] += x - prev
        count += delta[x]
        prev = x

    def pct(a, b):
        return 100 * sum(n for k, n in hist.items() if a <= k <= b) / (stop - start)

    return dict(win_min=min(hist), win_max=max(hist), win_lt25_pct=pct(0, 24),
                win25_30_pct=pct(25, 30), win_gt30_pct=pct(31, len(times)))


def quantile(values, q):
    return sorted(values)[ceil(len(values) * q) - 1] if values else None


def cadence(frames, start, end):
    times = sorted(f.shown for f in frames.values())
    gaps = [(b - a) / 1000 for a, b in zip([start] + times, times + [end])]
    return dict(fps=len(times) * SECOND / (end - start),
                gap95_ms=quantile(gaps, .95), max_gap_ms=max(gaps),
                **windows(times, start, end))


def timing(frames, start, end, deadline):
    inside = {s: f for s, f in frames.items() if start <= s < end and f.shown < end}
    timely = {s: f for s, f in inside.items() if f.shown - s <= deadline}
    latency = [(f.shown - s) / 1000 for s, f in frames.items() if start <= s < end]
    fresh = cadence(timely, start, end)
    visible = cadence(inside, start, end)
    # Keep existing deadline-based column names. Late but visible changes also
    # fill screen refreshes, so measure their contribution separately.
    return timely, dict(ever=len(latency), in_segment=len(inside), timely=len(timely),
                        timely_fps=fresh.pop('fps'), ever_latency95_ms=quantile(latency, .95),
                        **fresh, **{'visible_' + k: v for k, v in visible.items()})


def paired(a, b, sources):
    keys = sorted(a.keys() & b.keys())
    edge = [k for k in keys if a[k].pixels and b[k].pixels]
    if any(a[k].pixels != b[k].pixels for k in edge):
        raise ValueError('source edge mask size differs on paired frame')
    result = dict(common=len(keys), common_pct=100 * len(keys) / sources if sources else None,
                  edge_common=len(edge), edge_pct=100 * len(edge) / sources if sources else None)
    for tag, frames in [('a', a), ('b', b)]:
        db = [frames[k].db for k in keys]
        mse = [frames[k].edge for k in edge]
        result.update({tag + '_db_mean': fmean(db) if db else None,
                       tag + '_db10': quantile(db, .1),
                       tag + '_edge_mse_mean': fmean(mse) if mse else None,
                       tag + '_edge_mse90': quantile(mse, .9)})
    return result


def distribution(frames):
    """All displayed changes, even when the other run did not show that source."""
    db = [f.db for f in frames.values()]
    mse = [f.edge for f in frames.values() if f.pixels]
    return dict(db10=quantile(db, .1), db50=quantile(db, .5),
                edge_count=len(mse), edge_mse90=quantile(mse, .9))


def compare(left, right, deadline, names, hz=0, steps=1):
    if steps < 1 or steps > 256 or (not hz and steps != 1):
        raise ValueError('expected 1 to 256 phases and a positive display rate for a sweep')
    a, b = index(left), index(right)
    found = set()
    if not names and a.keys() != b.keys():
        raise ValueError(f'worlds only in A: {len(a.keys()-b.keys())}, '
                         f'only in B: {len(b.keys()-a.keys())}')
    for world in sorted(a.keys() & b.keys(), key=lambda k: a[k][1]['name']):
        path, ma = a[world]
        other, mb = b[world]
        if names and ma['name'] not in names:
            continue
        found.add(ma['name'])
        for key in ('name', 'session', 'source_hash', 'rng_layout', 'seed', 'codec', 'byte_model', 'byte_noise'):
            if not ma[key] or ma[key] != mb[key]:
                raise ValueError(f'{world}: unmatched {key}')
        if ma['error'] or mb['error'] or ma['codec'] != 'h264':
            raise ValueError(f'{world}: expected successful H.264 traces')
        first, second = trace(path), trace(other)
        changes, phases = first[:2]
        if first[:2] != second[:2]:
            raise ValueError(f'{world}: action or change timeline differs')
        for phase in range(steps):
            fa = project(first, hz, phase, steps)
            fb = project(second, hz, phase, steps)
            for scope, ids, action, start, end in segments(phases):
                sources = bisect_left(changes, end) - bisect_left(changes, start)
                row = dict(case=ma['name'], world=world, scope=scope, phases=ids, action=action,
                           start_us=start, end_us=end, deadline_us=deadline, display_hz=hz, sources=sources)
                if steps > 1:
                    row.update(display_phase=phase, display_steps=steps)
                pools = []
                for prefix, frames in [('a_', fa), ('b_', fb)]:
                    timely, stats = timing(frames, start, end, deadline)
                    row.update({prefix + k: v for k, v in stats.items()})
                    pools.append(timely)
                row.update(paired(*pools, sources))
                ever = [{s: f for s, f in frames.items() if start <= s < end}
                        for frames in (fa, fb)]
                row.update({'ever_' + key: value for key, value in paired(*ever, sources).items()})
                for tag, shown in zip(('a_', 'b_'), ever):
                    row.update({tag + 'all_' + k: v for k, v in distribution(shown).items()})
                yield {k: round(v, 4) if isinstance(v, float) else v for k, v in row.items()}
    if not found or names - found:
        raise ValueError(f'no matched worlds for {sorted(names-found) or "input archives"}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('candidate', type=Path)
    parser.add_argument('--names', nargs='+', default=[])
    parser.add_argument('--deadline-ms', type=int, default=100)
    parser.add_argument('--display-hz', type=int, default=0,
                        help='sample latest decoded picture on an ideal display, 0 for trace time')
    parser.add_argument('--display-phases', type=int, default=1,
                        help='sample N evenly spaced offsets over a single refresh period (1-256)')
    args = parser.parse_args()
    if not 1 <= args.display_phases <= 256 or (args.display_hz <= 0 and args.display_phases > 1):
        parser.error('use 1 to 256 phases and a positive display rate for a sweep')
    if args.display_hz < 0:
        parser.error('display frequency must not be negative')
    if args.deadline_ms <= 0:
        parser.error('deadline must be positive')
    rows = list(compare(args.baseline, args.candidate, args.deadline_ms * 1000, set(args.names),
                        args.display_hz, args.display_phases))
    writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]))
    writer.writeheader()
    writer.writerows(rows)
