"""Reconstruct the optional startup-400 list from development profiles only (NumPy)."""
import argparse
import csv
import hashlib
from pathlib import Path
import runpy

import numpy as np

HERE = Path(__file__).resolve().parent
BANK = HERE.parent / 'crates/e2e/traces/mmsys24'
QUOTAS = {'outage': 32, 'flat': 48, 'vary': 160, 'loss': 160}


def category(profile):
    losses = {p[2] for p in profile}
    if 1000 in losses:
        return 'outage'
    if losses != {0}:
        return 'loss'
    return 'vary' if len(profile) > 1 else 'flat'


def describe(x):
    change = x[17:] - x[:-17]
    return [*np.quantile(x, [0, .1, .5, .9, 1]), *x[:16:4], x[-1], x.mean(), x.std(),
            change.max(), change.min(), *map(np.mean, np.array_split(x, 10))]


def features(profile):
    data = np.asarray(profile)
    samples = data[np.searchsorted(data[:, 0], np.arange(0, 10000, 60), side='right') - 1]
    return describe(np.log1p(samples[:, 1] / 1000)) + describe(np.sqrt(samples[:, 2] / 1000))


def prefix(profile, ms):
    return tuple(p for p in profile if p[0] < ms)


def extend(group, quota, candidates, selected, profiles):
    values = np.array([features(profiles[i]) for i in candidates])
    values = (values - values.min(0)) / np.maximum(np.ptp(values, axis=0), 1e-8)
    distance = np.full(len(values), np.inf)
    used = {ms: {prefix(profiles[i], ms) for i in selected} for ms in (1000, 500)}
    starts = {ms: [prefix(profiles[i], ms) for i in candidates] for ms in used}

    def include(index):
        np.minimum(distance, ((values - values[index]) ** 2).sum(axis=1), out=distance)
        distance[index] = -1
        for ms in used:
            used[ms].add(starts[ms][index])

    seeds = [j for j, case in enumerate(candidates) if case in selected]
    for index in seeds:
        include(index)
    for _ in range(quota - len(seeds)):
        choices = distance
        if group != 'outage':
            for ms, seen in used.items():
                unused = np.where([v not in seen for v in starts[ms]], choices, -1)
                if unused.max() >= 0:
                    choices = unused
        # Ties retain the first catalog ID. Prefer a new prefix when available.
        index = choices.argmax()
        selected.append(candidates[index])
        include(index)


def write_selection(path):
    with path.open('x', encoding='ascii', newline='') as output:
        write_rows(csv.writer(output, lineterminator='\n'))


def write_rows(writer):
    worlds = runpy.run_path(str(HERE / 'mmsys_worlds.py'))
    bank = BANK / 'dev'
    rows = worlds['columns'](bank / 'cases.csv', 'case split kind band')
    dev = {r['case']: r for r in rows if r['split'] == 'dev'}
    with (BANK / 'cases.csv').open() as f:
        original = [r['case'] for r in csv.DictReader(f)]
    profiles = worlds['profiles'](bank, worlds['cases'](bank), set(dev), 10000)
    unique = {}
    for case in original + sorted(dev):
        unique.setdefault(tuple(profiles[case]), case)
    selected = original.copy()
    for group, quota in QUOTAS.items():
        ids = [i for p, i in unique.items() if category(p) == group]
        extend(group, quota, ids, selected, profiles)
    writer.writerow(['case', 'original75', 'first10s_category', 'call_kind', 'band', 'window_sha256'])
    for case in selected:
        profile = tuple(profiles[case])
        fingerprint = hashlib.sha256(str(profile).encode('ascii')).hexdigest()
        writer.writerow([case, int(case in original), category(profile),
                         dev[case]['kind'], dev[case]['band'], fingerprint])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    write_selection(parser.parse_args().out)
