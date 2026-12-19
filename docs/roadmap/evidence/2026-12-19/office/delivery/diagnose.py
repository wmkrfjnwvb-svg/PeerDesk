"""Diagnose switching delays and compare quality on exactly the same sources across all builds."""
from collections import Counter
from statistics import fmean


def switch_intervals(phases):
    return [(a, b) for kind, a, b in phases if kind in ('Maximizing', 'Minimizing')]


def pressure(motion, group, version, run):
    for world, (path, meta) in sorted(motion.index(run).items(), key=lambda e: e[1][1]['name']):
        changes, phases, _, decoded = motion.trace(path)
        windows = switch_intervals(phases)

        def active(t):
            return any(a <= t < b for a, b in windows)

        gates = Counter(r['decision'] for r in motion.read(path / 'opportunities.csv')
                        if active(int(r['at_us'])) and r['source_changed'] == 'true')
        if sum(gates.values()) != sum(active(t) for t in changes):
            raise ValueError(f'{world}: missing decision')
        starts = [r for r in motion.read(path / 'frames.csv') if active(int(r['captured_us']))]
        times = []
        for f in starts:
            fid = int(f['frame_id'])
            if fid not in decoded:
                continue
            times.append((int(f['encoded_us'])-int(f['captured_us']),
                          int(f['last_send_us'])-int(f['first_send_us']),
                          int(decoded[fid]['enqueued_us'])-int(f['first_send_us']),
                          int(decoded[fid]['queue_us']), int(decoded[fid]['service_us'])))
        row = dict(group=group, case=meta['name'], world=world, version=version, sources=sum(gates.values()))
        for gate in ('start', 'cadence', 'in_flight', 'pacer', 'key_pending'):
            row[gate] = gates.pop(gate, 0)
        row.update(other=sum(gates.values()), captured=len(starts), decoded_shown=len(times))
        for name, values in zip(('encode', 'send_span', 'transfer', 'decode_queue', 'decode'),
                                zip(*times), strict=True):
            row[name+'_p95_ms'] = motion.quantile(values, .95)/1000
        yield row


def common_quality(motion, group, runs):
    indexed = [motion.index(run) for run in runs]
    for world, (_, meta) in sorted(indexed[0].items(), key=lambda e: e[1][1]['name']):
        data = [motion.trace(idx[world][0]) for idx in indexed]
        changes, phases = data[0][:2]
        windows = switch_intervals(phases)
        sources = {t for t in changes if any(a <= t < b for a, b in windows)}
        common = []
        for i in range(16):
            frames = [motion.project(trace, 60, i, 16) for trace in data]
            # Require all three runs to show this source on this refresh offset.
            keys = sorted(sources.intersection(*(f.keys() for f in frames)))
            triples = [[f[t] for f in frames] for t in keys]
            if any(len({x.pixels for x in trio}) != 1 for trio in triples):
                raise ValueError(f'{world}: edge masks differ')
            common.append(triples)
        for j, version in enumerate(('burst', 'candidate'), 1):
            row = dict(group=group, case=meta['name'], world=world, version=version,
                       sources=len(sources), common_min=min(map(len, common)), common_max=max(map(len, common)))
            for metric in ('db', 'edge'):
                deltas = [[getattr(t[j], metric)-getattr(t[0], metric) for t in triples
                           if getattr(t[0], metric) is not None] for triples in common]
                valid = [d for d in deltas if d]
                row[metric+'_phases'] = len(valid)
                row[metric+'_mean_delta'] = fmean(map(fmean, valid)) if valid else None
                worst = min if metric == 'db' else max
                row[metric+'_worst_median_delta'] = worst((motion.quantile(d, .5) for d in valid), default=None)
                row[metric+'_worst_delta'] = worst((worst(d) for d in valid), default=None)
            yield row
