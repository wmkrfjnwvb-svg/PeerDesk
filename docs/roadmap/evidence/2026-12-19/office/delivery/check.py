"""Check public paired evidence and print the switch results, without private inputs."""
from collections import defaultdict
import csv
from pathlib import Path
from statistics import fmean

ROOT = Path(__file__).resolve().parent
VERSIONS = ('v1', 'burst', 'candidate')
CASES = {'hd': 6, 'warm': 6, 'cross': 6, 'extra': 8, 'validation': 8,
         'software-hd': 6, 'software-cross': 6}


def require(condition, label):
    if not condition:
        raise ValueError(label)


def read(name):
    with (ROOT / (name + '.csv')).open(encoding='utf-8', newline='') as stream:
        return list(csv.DictReader(stream))


def paired(name, count, fields):
    rows = read(name)
    versions = defaultdict(list)
    for row in rows:
        key = tuple(row[field] for field in fields.split())
        versions[key].append(row['version'])
    require(len(versions) == count, name + ' coverage')
    for key, values in versions.items():
        require(sorted(values) == sorted(VERSIONS), (name, key, values))
    return rows


def check():
    total = sum(CASES.values())
    detail = paired('detail', total, 'group case world sources')
    pressure = paired('pressure', total, 'group case world sources')
    masks = read('common')
    identities = {tuple(r[k] for k in ('group', 'case', 'world', 'version', 'sources'))
                  for r in detail if r['version'] != 'v1'}
    require(len(masks) == len(identities) and identities ==
            {tuple(r[k] for k in ('group', 'case', 'world', 'version', 'sources')) for r in masks},
            'three-way intersection')
    for r in masks:
        require(0 < int(r['common_min']) <= int(r['common_max']) <= int(r['sources']), r['case'])
        require(int(r['db_phases']) == 16, r['case'])
    for r in pressure:
        require(sum(int(r[k]) for k in ('start', 'cadence', 'in_flight', 'pacer', 'key_pending', 'other'))
                == int(r['sources']), r['case'])
    motion = paired('motion', total + CASES['warm'], 'group case world sources phases action')
    response = paired('response', len(CASES), 'group sources')
    for name, count in [('short', 7), ('repeat', 15)]:
        rows = paired(name, count, 'case world adapter sources active_ms')
        for row in rows:
            require(int(row['worst_missing']) == 0, (name, row['case']))
            for part in ('first_stable40', 'final_stable40', 'clear40'):
                n = int(row[part + '_phases'])
                require(0 <= n <= 16 and bool(n) == bool(row[part + '_worst_ms']), (name, part))

    for row in motion:
        require(int(row['starts']) == 16, row['case'])
        require(row['action'] == 'switch' or
                (row['action'] == 'motion' and row['group'] == 'warm'), row['action'])
        for metric in ('visible_', 'timely_'):
            require(0 <= int(row[metric+'in_band']) <= int(row[metric+'ge25']) <= 16, row['case'])
        require(int(row['timely_ge25']) <= int(row['visible_ge25']), row['case'])
        for metric in ('all_db10', 'all_db50', 'all_edge_mse90'):
            require(int(row[metric+'_phases']) == 16, (row['case'], metric))

    print('group version phases visible>=25 timely>=25 band25-30 mean_fps p95_ms p99_ms '
          'min_dY50_dB max_dEdge90 mean_Mbps')
    for r in response:
        g, v = r['group'], r['version']
        def subset(data):
            return [a for a in data if (a['group'], a['version']) == (g, v)]

        ms = [a for a in subset(motion) if a['action'] == 'switch']
        ds = subset(detail)

        def ids(rows):
            return {(a['case'], a['world'], a['sources']) for a in rows}

        require(len(ms) == len(ds) == CASES[g] == len(ids(ms)) and ids(ms) == ids(ds) == ids(subset(pressure)), (g, v))
        require(sum(int(a['sources']) for a in ms) == int(r['sources']) ==
                int(r['exact']) + int(r['merged']) + int(r['missing']), (g, v, 'sources'))
        require(int(r['missing']) == 0 and all(int(a['worst_missing']) == 0 for a in ds),
                (g, v, 'missing'))
        stages = [float(r[k]) for k in r if k.startswith('tail_') and k != 'tail_response_ms']
        require(len(stages) == 8 and abs(sum(stages)-float(r['tail_response_ms'])) <= 0.0005,
                (g, v, 'stage sum'))
        print(g, v, len(ms)*16, *(sum(int(a[key]) for a in ms)
                                  for key in ('visible_ge25', 'timely_ge25', 'visible_in_band')),
              round(fmean(float(a['visible_mean_fps']) for a in ms), 2), r['p95_ms'], r['p99_ms'],
              min(float(a['all_db50_worst_delta']) for a in ms),
              max(float(a['all_edge_mse90_worst_delta']) for a in ms),
              round(fmean(float(a['switch_wire_mbps']) for a in ds), 2))

    paths = read('link')
    factors = {(int(a['rate_mbps']), float(a['base_rtt_ms']), float(a['jitter_ms'])) for a in paths}
    require(len(paths) == 8 and factors == {(r, t, j) for r in (25, 100)
                                            for t in (6.4, 36) for j in (0.8, 3)}, 'link sweep')
    for a in paths:
        require(0 <= int(a['already_arrived']) <= int(a['original_no_later']) <= int(a['rtx'])
                <= int(a['scheduled']), 'link repair')
    links = 'fast local mobile slow spike reorder'.split()
    expected = {(g, link): count for g, count in [('latest', 7), ('repeat', 42)] for link in links}
    expected.update({('older', link): 38 for link in ('envelope', 'mobile')})
    fixed = read('fixed')
    require(len(fixed) == len(expected) and
            {(r['group'], r['link']): int(r['pairs']) for r in fixed} == expected, 'fixed pairs')
    print('Checked', sum(expected.values()), 'fixed pairs. Data consistency only, not a release gate.')


if __name__ == '__main__':
    check()
