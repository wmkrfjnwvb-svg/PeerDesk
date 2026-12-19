"""Recalculate one set of office-motion comparisons from three archived runs."""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
from statistics import fmean
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[5] / 'scripts' / 'office-replay'))
import motion
import response
from detail import details
from diagnose import common_quality, pressure


def fmt(item):
    return {k: round(v, 4) if isinstance(v, float) else v for k, v in item.items()}


def emit(path, rows):
    with path.open('x', encoding='utf-8', newline='') as f:
        out = csv.DictWriter(f, fieldnames=list(rows[0]), lineterminator='\n')
        out.writeheader()
        out.writerows(fmt(row) for row in rows)


def segments(group, version, base, run):
    sets = defaultdict(list)
    for row in motion.compare(base, run, 100_000, set(), 60, 16):
        if row['scope'] == 'run':
            sets[row['case'], row['world'], row['action'], row['phases']].append(row)
    for (case, world, action, phases), rows in sorted(sets.items()):
        if {r['display_phase'] for r in rows} != set(range(16)) or len(rows) != 16:
            raise ValueError(f'{case}: incomplete phase sweep')
        prefix = dict(group=group, case=case, world=world, version=version, action=action, phases=phases,
                      starts=len(rows), sources=rows[0]['sources'])
        for kind in ('visible_', ''):
            key = 'b_' + kind
            name = kind or 'timely_'
            fps = 'b_visible_fps' if kind else 'b_timely_fps'
            lo = [r[key+'win_min'] for r in rows]
            hi = [r[key+'win_max'] for r in rows]
            if None in lo or None in hi:
                raise ValueError(f'{case}: requires at least one full second')
            prefix.update({
                name+'mean_fps': fmean(r[fps] for r in rows),
                name+'min': min(lo), name+'max': max(hi),
                name+'ge25': sum(x >= 25 for x in lo),
                name+'in_band': sum(l >= 25 and h <= 30 for l, h in zip(lo, hi)),
                name+'in_band_pct': fmean(r[key+'win25_30_pct'] for r in rows),
                name+'longest_ms': max(r[key+'max_gap_ms'] for r in rows),
            })
        for metric in ('db10', 'edge_mse90', 'all_db10', 'all_db50', 'all_edge_mse90'):
            diffs = [r['b_'+metric] - r['a_'+metric] for r in rows
                     if None not in (r['b_'+metric], r['a_'+metric])]
            worst = max if 'edge' in metric else min
            prefix[metric+'_phases'] = len(diffs)
            prefix[metric+'_worst_delta'] = worst(diffs, default=None)
        prefix['min_paired'] = min(r['common'] for r in rows)
        yield prefix


def latency(group, version, run):
    rows = [r for r in response.rows(run, 60) if r['action'] in ('Maximizing', 'Minimizing')]
    covered = [r for r in rows if r['response_us'] is not None]
    times = [r['response_us'] for r in covered]
    p95 = motion.quantile(times, .95)
    if not times:
        raise ValueError('no visible switch updates')
    tail = [r for r in covered if r['response_us'] >= p95]
    row = dict(group=group, version=version, sources=len(rows), missing=len(rows)-len(covered),
               exact=sum(r['state']=='exact' for r in rows),
               merged=sum(r['state']=='superseded' for r in rows),
               p50_ms=motion.quantile(times, .5)/1000, p95_ms=p95/1000,
               p99_ms=motion.quantile(times, .99)/1000, worst_ms=max(times)/1000, tail=len(tail))
    for name in ('response', *response.STAGES):
        row['tail_'+name+'_ms'] = fmean(r[name+'_us'] for r in tail)/1000
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('group')
    for name in ('v1', 'burst', 'candidate', 'output'):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    quality, stages, per_case, gates = [], [], [], []
    for name in ('v1', 'burst', 'candidate'):
        run = getattr(args, name)
        quality.extend(segments(args.group, name, args.v1, run))
        stages.append(latency(args.group, name, run))
        gates.extend(pressure(motion, args.group, name, run))
        per_case.extend(details(args.group, name, run, motion))
    shared = list(common_quality(motion, args.group, (args.v1, args.burst, args.candidate)))
    args.output.mkdir(exist_ok=False, parents=True)
    emit(args.output/'common.csv', shared)
    emit(args.output/'pressure.csv', gates)
    emit(args.output/'motion.csv', quality)
    emit(args.output/'detail.csv', per_case)
    emit(args.output/'response.csv', stages)


if __name__ == '__main__':
    main()
