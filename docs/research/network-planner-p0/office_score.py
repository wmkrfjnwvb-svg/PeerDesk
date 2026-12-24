"""Score same-source first picture, active periods, regressions and idle recovery."""
import argparse
from bisect import bisect_left, bisect_right
from collections import defaultdict
import csv
from itertools import groupby
import math
from pathlib import Path
import runpy

quality = runpy.run_path(str(Path(__file__).resolve().parents[3] / 'scripts' / 'frame_quality.py'))


def percentile(values, p):
    return sorted(values)[math.ceil(p*len(values))-1] if values else None


def stable_recovery(frames, start, end, latest):
    """Time to the beginning of the final clear interval, including a held, correct frame."""
    stable = None
    for at, source, db in frames:
        if at >= end:
            break
        if source != latest or db < 38:
            stable = None
        elif stable is None:
            stable = max(start, at)
    return stable - start if stable is not None else None


def dips(frames, end):
    """A fall below 36 after reaching 38. A later >=38 closes the interval, even across edits."""
    clear = since = None
    rows = []
    for at, _, db in frames:
        if db >= 38:
            if since is not None:
                rows.append((since, at-since, True))
                since = None
            clear = at
        elif db < 36 and clear is not None and since is None:
            since = at
    if since is not None:
        rows.append((since, end-since, False))
    return rows


def analyze(framefile, phases):
    with framefile.open() as stream:
        _, same, responses = quality['evaluate'](csv.DictReader(stream))
    same_drops = defaultdict(int)
    for row in same:
        same_drops[row['world_hash']] += 1
    change = {r['world_hash']: r for r in responses}
    with framefile.open() as stream:
        for key, events in groupby(csv.DictReader(stream), lambda r:r['world_hash']):
            rows = phases[key]
            starts, shown = [], []
            ends, total = [], 0
            for r in rows:
                total += int(r['duration_us'])
                ends.append(total)
            visible = {}
            end = None
            for e in events:
                at = int(e['at_us'])
                if e['event'] == 'source':
                    starts.append(at)
                elif e['event'] == 'shown':
                    db = float(e['luma_psnr_db'])
                    if not math.isfinite(db):
                        raise ValueError(f'unknown quality in {key}')
                    when = int(e['captured_us'])
                    source = int(e['captured_source'])
                    if source != bisect_right(starts, when):
                        raise ValueError(f'source mismatch in {key}')
                    if when >= total or when > at:
                        raise ValueError(f'invalid capture time in {key}')
                    # For simultaneous renders only the last picture is visible.
                    active = rows[bisect_right(ends, when)]['action'] != 'idle'
                    visible[at] = (source, db, active)
                elif e['event'] == 'end':
                    end = at
            if end != total or len(rows) != int(rows[0]['phase_count']):
                raise ValueError(f'incomplete timeline {key}, {end} vs {total}')
            shown = [(t, src, db) for t, (src, db, _) in visible.items() if t < end]
            motion = [db for t, (_, db, active) in visible.items() if t < end and active]
            times = [f[0] for f in shown]
            stops = []
            for i, r in enumerate(rows):
                if i and r['action'] == 'idle' and rows[i-1]['action'] != 'idle':
                    start = ends[i-1]
                    # Include the on-screen picture at start, but never inherit a different edit.
                    first = max(0, bisect_right(times, start)-1)
                    target = bisect_left(starts, ends[i])
                    dt = stable_recovery(shown[first:bisect_left(times, ends[i])], start, ends[i], target)
                    stops.append(dict(world_hash=key, phase=i+1, after=rows[i-1]['action'],
                                      window_us=ends[i]-start, stable38_us=dt,
                                      pass_500=int(dt is not None and dt <= 500_000)))
            first_time, first_src, first_db = shown[0] if shown else (None, None, None)
            sharp = next((t for t, _, db in shown if db >= 38), None)
            sharp_current = next((t for t, src, db in shown
                                  if db >= 38 and src == bisect_right(starts, t)), None)
            current = bool(first_src) and first_src == bisect_right(starts, first_time)
            drops = dips(shown, end)
            resp = change[key]
            yield dict(world_hash=key, name=rows[0]['name'], first_us=first_time, first_db=first_db,
                       first38_us=sharp, first38_current_us=sharp_current,
                       media_1s_38=int(current and first_db>=38 and first_time<=1_000_000),
                       current_first=int(current),
                       final_db=shown[-1][2] if shown else None,
                       final_current=int(bool(shown) and shown[-1][1]==len(starts)),
                       motion_frames=len(motion), motion_p10_db=percentile(motion, .1),
                       after_clear_dips=len(drops), recovered=sum(d[2] for d in drops),
                       observed_dip_us=sum(d[1] for d in drops), same_source_dips=same_drops[key],
                       stops=len(stops), stops_pass=sum(s['pass_500']for s in stops),
                       **{k:resp[k] for k in ('changes','delivered','pending','p95_us','p99_us','max_us')}), stops


def write(path, data):
    if not data:
        return
    with path.open('x', newline='', encoding='utf-8-sig') as stream:
        out = csv.DictWriter(stream, data[0], lineterminator='\n')
        out.writeheader()
        out.writerows(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pixels', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--sweep', type=Path, help='Check world identities against the completed sweep.')
    args = parser.parse_args()
    stats, stops, seen = [], [], set()
    for f in sorted(args.pixels.glob('*/phases.csv')):
        phases = defaultdict(list)
        with f.open() as src:
            for row in csv.DictReader(src):
                phases[row['world_hash']].append(row)
        for metric, windows in analyze(f.parent/'frames.csv', phases):
            key = metric['world_hash']
            if key in seen:
                raise ValueError(f'duplicate {key}')
            seen.add(key)
            metric['suite'] = f.parent.name.split('-')[0]
            stats.append(metric)
            stops.extend(windows)
    if not stats:
        raise ValueError('no completed worlds')
    if args.sweep:
        with (args.sweep/'combined.csv').open(encoding='utf-8-sig') as stream:
            batch = list(csv.DictReader(stream))
        by_hash = {r['world_hash']: r for r in batch}
        if len(by_hash) != len(batch) or seen != set(by_hash):
            raise ValueError('missing, extra or duplicate worlds relative to batch')
        for row in stats:
            world = by_hash[row['world_hash']]
            if (world['suite'], world['name']) != (row['suite'], row['name']):
                raise ValueError(f"world mismatch in {row['world_hash']}")
    args.out.mkdir(parents=True)
    write(args.out/'quality.csv', stats)
    write(args.out/'stops.csv', stops)
    print(len(stats), 'worlds', len(stops), 'stops')


if __name__ == '__main__':
    main()
