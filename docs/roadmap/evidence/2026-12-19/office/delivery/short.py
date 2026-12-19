"""Two short switch sequences with service times from the seven recent sessions."""
import argparse
from bisect import bisect_left
from statistics import fmean
from pathlib import Path

from detail import sustained
from review import emit, motion


def subsecond(base, run, version, adapter):
    for row in motion.compare(base, run, 100_000, set(), 60, 1):
        if row['scope'] == 'run' and row['action'] == 'switch':
            if row['end_us'] - row['start_us'] >= 1_000_000:
                raise ValueError('expected a subsecond switch')
    for world, (folder, meta) in sorted(motion.index(run).items(), key=lambda e: e[1][1]['name']):
        data = motion.trace(folder)
        changes, phases, shown, _ = data
        windows = [(a, b) for scope, _, kind, a, b in motion.segments(phases)
                   if (scope, kind) == ('run', 'switch')]
        if len(windows) != 2:
            raise ValueError('expected two switching intervals')
        switches = [s for s in changes if any(a <= s < b for a, b in windows)]
        visible, timely, db, delays, missing, clear = [], [], [], [], [], []
        settled = [[], []]
        for phase in range(16):
            p = motion.project(data, 60, phase, 16)
            frames = {t: f for t, f in p.items() if any(a <= t <= f.shown < b for a, b in windows)}
            visible.append(len(frames))
            timely.append(sum(f.shown-t <= 100_000 for t, f in frames.items()))
            if frames:
                db.append(motion.quantile([f.db for f in frames.values()], .1))
            display = list(motion.presentations(shown, 60, phase, 16))
            sources = [c for _, c, _, _ in display]
            if sources != sorted(sources):
                raise ValueError('non-monotonic display source')
            latency = []
            for s in switches:
                k = bisect_left(sources, s)
                if k < len(display):
                    latency.append(display[k][0]-s)
            if not latency:
                raise ValueError('no responses')
            missing.append(len(switches)-len(latency))
            delays.append(motion.quantile(latency, .95))
            for i, (a, b) in enumerate(windows):
                last_motion = max(t for t in switches if a <= t < b)
                next_action = next((t for t in changes if t >= b), None)
                reached = sustained(display, last_motion, next_action)
                if reached is not None:
                    settled[i].append(reached)
            last = changes[-1]
            first = next((t-last for t, c, _, value in display if c >= last and value >= 40), None)
            if first is not None:
                clear.append(first)
        yield dict(case=meta['name'], world=world, adapter=adapter, version=version,
                   sources=len(switches), active_ms=sum(b-a for a, b in windows)/1000,
                   active_visible_mean=fmean(visible), active_timely_mean=fmean(timely),
                   active_visible_min=min(visible), worst_missing=max(missing),
                   p95_mean_ms=fmean(delays)/1000, p95_worst_ms=max(delays)/1000,
                   clear40_phases=len(clear), clear40_worst_ms=max(clear)/1000 if clear else None,
                   first_stable40_phases=len(settled[0]),
                   first_stable40_worst_ms=max(settled[0])/1000 if settled[0] else None,
                   final_stable40_phases=len(settled[1]),
                   final_stable40_worst_ms=max(settled[1])/1000 if settled[1] else None,
                   active_db10_phases=len(db), active_db10_worst=min(db, default=None))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repeat', action='store_true')
    parser.add_argument('root', type=Path)
    parser.add_argument('candidate')
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    rows = []
    suffix = '-repeat' if args.repeat else '-seeds'
    adapters = [('', 'area-blind')]
    if not args.repeat:
        adapters.append(('native', 'openh264'))
    for prefix, adapter in adapters:
        base = args.root / (prefix + 'mirror' + suffix)
        for version, tag in [('v1', 'mirror'), ('burst', 'reference'), ('candidate', args.candidate)]:
            rows.extend(subsecond(base, args.root / (prefix + tag + suffix), version, adapter))
    emit(args.out, rows)
