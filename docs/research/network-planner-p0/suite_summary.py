"""Summarize checked replays. Keep input aliases separate from unique worlds.

Inputs are the complete CSVs written by replay_suite.py, not archived scores.
All operation percentiles pool the actual responses, excluding the first image.
"""
import argparse
from collections import defaultdict
import csv
from pathlib import Path

from replay import pct, read, sha
from frame_quality import evaluate


def metrics(root, row, verified=None):
    path = root / row['group'] / row['case'] / 'frames.csv'
    if sha(path) != row['frames_sha']:
        raise ValueError(f'frames changed for {path}')
    if verified is None:
        with path.open(newline='') as f:
            responses, _, _ = evaluate(csv.DictReader(f))
        changes = len(responses) - 1
        waits = [r['wait_us'] for r in responses[1:] if r['wait_us'] is not None]
    else:
        # Both files have independently verified, equal hashes.
        changes, waits = verified
    if len(waits) != int(row['delivered']) or changes != int(row['changes']):
        raise ValueError(f'inconsistent change count for {path}')
    return waits


def baseline_index(baseline):
    # A previous comparison is also a complete run. Its unprefixed columns
    # identify that run, while its before_* columns belong to an older one.
    source = baseline / 'all-scores.csv'
    rows = read(source if source.exists() else baseline / 'all-paired.csv')
    controls = {(v['group'], v['case']): v for v in rows}
    if len(rows) != len(controls):
        raise ValueError('duplicate baseline entries')
    return controls


def summarize(baseline, trial, dest):
    rows = read(trial / 'all-paired.csv')
    controls = baseline_index(baseline)
    if not rows or len(rows) != len(controls) or len(rows) != len({(r['group'], r['case']) for r in rows}):
        raise ValueError('unpaired or duplicate entries')
    groups = defaultdict(list)
    seen = {}
    for row in rows:
        key = row['group'], row['case']
        before = controls[key]
        for name in ['world_hash', 'input', 'changes', 'temporal']:
            if before[name] != row[name]:
                raise ValueError(f'input mismatch for {key}')
        if before['binary'] != row['before_binary']:
            raise ValueError(f'control binary changed for {key}')
        for name in ['frames', 'phases']:
            if before[name + '_sha'] != row['before_' + name]:
                raise ValueError(f'control changed for {key}')
        old = metrics(baseline, before)
        reuse = (int(before['changes']), old) if row['frames_sha'] == before['frames_sha'] else None
        new = metrics(trial, row, reuse)
        item = (before, row, old, new)
        groups[row['group']].append(item)
        groups['all-entries'].append(item)
        groups['synchronous' if row['temporal'] == '1' else 'wall-decode'].append(item)
        if row['group'].startswith('p0-'):
            groups['p0'].append(item)
        if row['world_hash'] not in seen:
            seen[row['world_hash']] = item
            groups['unique'].append(item)
        else:
            first = seen[row['world_hash']]
            if any(first[i][k] != item[i][k] for i in (0, 1) for k in ('frames_sha', 'phases_sha')):
                raise ValueError(f'different outcomes for an alias of {key}')
    output = []
    for name, items in sorted(groups.items()):
        line = dict(group=name, cases=len(items), issues=sum(bool(v['issues']) for _, v, _, _ in items))
        for i, prefix in enumerate(('before_', 'after_')):
            selected = [x[i] for x in items]
            waits = [wait for x in items for wait in x[2 + i]]
            first = [int(v['first_us']) for v in selected if v['first_us']]
            for k in ['changes', 'delivered', 'pending', 'freezes', 'bad', 'sent_bytes',
                      'current38_3s', 'stops', 'stops_pass']:
                line[prefix + k] = sum(int(v[k]) for v in selected)
            line[prefix + 'no_picture'] = len(items) - len(first)
            line[prefix + 'first_p95_us'] = pct(first, 95)
            for p in (50, 95, 99):
                line[prefix + f'change_p{p}_us'] = pct(waits, p)
            line[prefix + 'over_200ms'] = sum(v > 200_000 for v in waits)
        for k in ('same_output', 'faster', 'later', 'lost', 'matched', 'capture_earlier',
                  'capture_later', 'capture_higher', 'capture_lower', 'capture_lost', 'capture_added'):
            line[k] = sum(int(v[k]) for _, v, _, _ in items)
        output.append(line)
    with dest.open('w', newline='') as f:
        writer = csv.DictWriter(f, output[0], lineterminator='\n')
        writer.writeheader()
        writer.writerows(output)
    return output


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('trial', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    summary = summarize(args.baseline, args.trial, args.output)
    for r in summary:
        print(r['group'], r['cases'], r['issues'], r['before_freezes'], r['after_freezes'],
              r['faster'], r['later'], r['lost'])
    if any(r['issues'] for r in summary):
        raise SystemExit(2)
