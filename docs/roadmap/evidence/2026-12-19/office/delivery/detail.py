"""Display-phase sensitivity, post-motion recovery and actual motion wire load."""
from bisect import bisect_left
from statistics import fmean


def sustained(display, start, stop=None):
    """First presentation staying above the proxy threshold to the next change or trace end."""
    since = None
    for at, capture, _, db in display:
        if stop is not None and at >= stop:
            break
        if capture >= start:
            if db < 40:
                since = None
            elif since is None:
                since = at - start
    return since


def details(group, version, run, motion):
    for world, (folder, meta) in sorted(motion.index(run).items(), key=lambda e: e[1][1]['name']):
        changes, phases, shown, decoded = motion.trace(folder)
        switching = [(start, end) for kind, start, end in phases if kind in ('Maximizing', 'Minimizing')]
        start, end = switching[0][0], switching[-1][1]
        if sum(b-a for a, b in switching) != end-start:
            raise ValueError('expected one continuous switching interval')
        active = [t for t in changes if start <= t < end]
        if changes[-1] != active[-1]:
            raise ValueError('expected no later source changes')
        wire = sum(int(p['wire_bytes']) for p in motion.read(folder/'pacing.csv')
                   if start <= int(p['at_us']) < end)
        frames = [f for f in motion.read(folder/'frames.csv') if start <= int(f['captured_us']) < end]
        rtx = sum(int(f['retry_bytes']) for f in frames)
        stats, final, clear, stable = [], [], [], []
        for phase in range(16):
            # Count each change at its first presentation or a newer presentation.
            display = list(motion.presentations(shown, 60, phase, 16))
            sources = [s for _, s, _, _ in display]
            if sources != sorted(sources):
                raise ValueError('presentations out of order')
            latency = []
            for change in active:
                k = bisect_left(sources, change)
                if k < len(display):
                    latency.append(display[k][0]-change)
            if not latency:
                raise ValueError('no switch responses')
            stats.append((len(active)-len(latency), motion.quantile(latency, .95)))
            settled = sustained(display, active[-1])
            if settled is not None:
                stable.append(settled)
            latest = [(t-active[-1], db) for t, s, _, db in display if s >= active[-1]]
            if latest:
                final.append(latest[-1][1])
            if any(db >= 40 for _, db in latest):
                clear.append(next(dt for dt, db in latest if db >= 40))
        yield dict(group=group, case=meta['name'], world=world, version=version,
                   sources=len(active), worst_missing=max(m for m, _ in stats),
                   best_p95_ms=min(t for _, t in stats)/1000, worst_p95_ms=max(t for _, t in stats)/1000,
                   switch_wire_mbps=wire*8/(end-start), change_retry_kb=rtx/1000,
                   biggest_kb=max(int(f['payload_bytes']) for f in frames)/1000,
                   final_phases=len(final), final_db_min=min(final, default=None),
                   stable40_phases=len(stable), stable40_worst_ms=max(stable)/1000 if stable else None,
                   clear40_phases=len(clear), clear40_mean_ms=fmean(clear)/1000 if clear else None,
                   clear40_worst_ms=max(clear)/1000 if clear else None)
