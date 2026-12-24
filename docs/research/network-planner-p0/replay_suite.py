"""Replay the desktop survey, benchmark worlds and P0 controls with a single policy.

Use separate output directories. A manifest is committed after checking both files.
A failed job can be rerun. No scores or outcomes from old releases enter the runner.
"""
import argparse
import concurrent.futures
import csv
from functools import partial
import gzip
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import time

from replay import ARCHIVE, REPO, cases, compare, measure, read, sha
from paired_frame_display import captures

SURVEY = ARCHIVE.parent / 'data/survey-2026-12-16'
SOURCE = Path('crates/e2e/bench/mmsys-startup/observations/replay-4fc78650')
LANES = {
    'start400': 'start400', 'extra': 'extra-full', 'ext': 'ext-full',
    'office': 'suite/office', 'fps': 'suite/fps', 'matrix': 'matrix-full', 'rdp': 'rdp-full',
}


def controls(inputs, history):
    for group, subdir in LANES.items():
        for src in sorted((inputs / subdir).glob('*.world')):
            lane = 'by-sa' if src.stem == 'b464639f2003a6ee' else group
            yield lane, src.stem, src
    for group, folder, count in [
        ('ms144', REPO / 'crates/e2e/bench/ms144/worlds', 144),
        ('user', REPO / 'crates/e2e/bench/user-startup-2026-12-10/worlds', 4),
        ('5g', REPO / 'docs/research/data/repro-5g-jitter', 4),
        ('fixtures', REPO / 'crates/e2e/bench/mmsys-startup/fixtures', 1),
        ('drops', history / SOURCE / 'drops', 6),
    ]:
        paths = sorted(folder.glob('*.world'))
        if len(paths) != count:
            raise ValueError(f'expected {count} inputs in {folder}')
        for src in paths:
            yield group, src.stem, src
    for key, (group, src) in cases('focus').items():
        yield 'p0-' + group, key, src


def expected_worlds():
    expected = {}
    for group in [*LANES, 'by-sa']:
        with gzip.open(SURVEY / group / 'results.csv.gz', 'rt', newline='') as f:
            for row in csv.DictReader(f):
                expected[group, row['name']] = row['world_hash']
    if len(expected) != 4840:
        raise ValueError('incomplete survey index')
    return expected


def checked(folder, identity):
    meta = json.loads((folder / 'manifest.json').read_text())
    if any(meta[k] != v for k, v in identity.items()):
        raise ValueError(f'incompatible replay in {folder}')
    for key in ['frames', 'phases']:
        if sha(folder / (key + '.csv')) != meta[key]:
            raise ValueError(f'changed {key} in {folder}')
    return meta


def use_temporal(src):
    # session.rs rejects temporal RGB proof with an asynchronous decoder.
    # Keep that world's original decoder and its measured wall-time floor.
    for line in src.read_text().splitlines():
        fields = line.partition('#')[0].split()
        if fields and fields[0] == 'decode_time':
            return fields[1:] == ['zero']
    return True


def replay(exe, binary_sha, policy, task, out, pause):
    group, key, src = task
    folder = out / group / key
    folder.mkdir(parents=True, exist_ok=True)
    mark = folder / 'manifest.json'
    identity = dict(input=sha(src), binary=binary_sha, temporal=use_temporal(src), policy=policy)
    if not mark.exists():
        while pause and pause.exists():
            time.sleep(1)
        env = dict(os.environ, PEERDESK_SIM_PLANNER=policy)
        for k in ['PEERDESK_ESTIMATOR', 'PEERDESK_PACE_FACTOR', 'TILE_DROP']:
            env.pop(k, None)
        start = time.monotonic()
        # desktop_metrics creates its frames file exclusively. A previous run
        # can leave an unfinished output behind if the machine goes away.
        with tempfile.TemporaryDirectory(dir=folder, prefix='pending-') as tmp:
            stages = Path(tmp) / 'phases.csv'
            frames = Path(tmp) / 'frames.csv'
            with stages.open('w') as f, (folder / 'run.log').open('w') as err:
                command = [exe, '--temporal'] if identity['temporal'] else [exe]
                subprocess.run([*command, '--frames', frames, src],
                               env=env, stdout=f, stderr=err, check=True)
            frames.replace(folder / 'frames.csv')
            stages.replace(folder / 'phases.csv')
        meta = dict(**identity, frames=sha(folder / 'frames.csv'), phases=sha(folder / 'phases.csv'),
                    secs=round(time.monotonic()-start, 3))
        tmp = folder / 'manifest.tmp'
        tmp.write_text(json.dumps(meta))
        tmp.replace(mark)
    checked(folder, identity)
    return task


def assess(task, out, before, expected):
    group, key, src = task
    folder = out / group / key
    identity = dict(input=sha(src), temporal=use_temporal(src))
    meta = checked(folder, identity)
    a = measure(folder)
    q = a[0]
    name = a[3][0]['name']
    world = q['world_hash']
    if group in LANES or group == 'by-sa':
        if expected.get((group, name)) != world:
            raise ValueError(f'different survey world for {folder}')
    if group == 'population' and key != world:
        raise ValueError(f'different A3 world for {folder}')
    timeline, new = captures(folder / 'frames.csv')
    common = len(new)
    flags = []
    row = dict(group=group, case=key, input=identity['input'],
               binary=meta['binary'], policy=meta['policy'], temporal=int(identity['temporal']), **q)
    if q['w18_pass'] == 0:
        flags.append('W18')
    if before:
        ref = before / group / key
        old_meta = checked(ref, identity)
        same = all(meta[h] == old_meta[h] for h in ['phases', 'frames'])
        b = a if same else measure(ref)
        pair = compare(group, key, b, a)
        flags.extend(pair.pop('issues').split())
        if same:
            old = new
        else:
            baseline, old = captures(ref / 'frames.csv')
            if baseline != timeline:
                raise ValueError(f'different timeline for {key}')
        shared = old.keys() & new.keys()
        common = len(shared)
        delta = dict(capture_earlier=sum(new[k][0] < old[k][0] for k in shared),
                     capture_later=sum(new[k][0] > old[k][0] for k in shared),
                     capture_higher=sum(new[k][1] > old[k][1] for k in shared),
                     capture_lower=sum(new[k][1] < old[k][1] for k in shared),
                     capture_added=len(new.keys() - old.keys()), capture_lost=len(old.keys() - new.keys()))
        flags.extend(k for k in ['capture_later', 'capture_lower', 'capture_lost'] if delta[k])
        row.update(pair, **delta, same_output=int(same), before_binary=old_meta['binary'],
                   before_frames=old_meta['frames'], before_phases=old_meta['phases'])
    row.update(matched=common, issues=' '.join(sorted(set(flags))))
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('inputs', type=Path)
    p.add_argument('out', type=Path)
    p.add_argument('--history', type=Path, default=REPO)
    p.add_argument('--before', type=Path)
    p.add_argument('--population', type=Path, help='additional A3 manifest output')
    p.add_argument('--binary', type=Path, help='omit to verify existing results only')
    p.add_argument('--policy', default='off')
    p.add_argument('--jobs', type=int, default=3)
    p.add_argument('--groups', nargs='+')
    p.add_argument('--pause', type=Path, help='pause launching new jobs while this file exists')
    p.add_argument('--shuffle', action='store_true')
    p.add_argument('--partial', action='store_true', help='verify finished jobs only')
    args = p.parse_args()
    if args.jobs < 1:
        p.error('jobs must be positive')
    tasks = list(controls(args.inputs, args.history))
    if len(tasks) != 5097 or len({(g, k) for g, k, _ in tasks}) != len(tasks):
        p.error('incomplete or duplicated input index')
    if args.population:
        index = read(args.population / 'index.csv')
        hashes = {r['world_hash'] for r in index}
        if len(index) != 430 or len(hashes) != 430 or len({r['cell'] for r in index}) != 94:
            p.error('incomplete A3 manifest')
        for key in sorted(hashes):
            if len(key) != 16 or not all(c in '0123456789abcdef' for c in key):
                p.error('invalid A3 world hash')
            tasks.append(('population', key, args.population / (key + '.world')))
    if args.before and args.out.resolve() == args.before.resolve():
        p.error('use a separate output directory')
    if args.groups:
        tasks = [t for t in tasks if t[0] in args.groups]
    if args.shuffle:
        random.Random(312).shuffle(tasks)
    if args.partial:
        if args.binary:
            p.error('partial verification cannot start jobs')
        tasks = [(g, k, src) for g, k, src in tasks if (args.out/g/k/'manifest.json').exists()]
    if not tasks:
        p.error('no worlds selected')
    expected = expected_worlds()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.binary:
        exe = args.binary.resolve()
        sha_cached = sha(exe)
        # Finish jobs charged against wall time before spawning CPU-bound workers.
        synchronous = []
        for task in tasks:
            if use_temporal(task[2]):
                synchronous.append(task)
            else:
                replay(exe, sha_cached, args.policy, task, args.out, args.pause)
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
            pending = [pool.submit(replay, exe, sha_cached, args.policy, task, args.out, args.pause) for task in synchronous]
            for i, job in enumerate(concurrent.futures.as_completed(pending), 1):
                group, key, _ = job.result()
                if i % 25 == 0 or i == len(synchronous):
                    print(i + len(tasks) - len(synchronous), len(tasks), group, key, flush=True)
        if sha(exe) != sha_cached:
            raise ValueError('binary changed')
    kind = 'partial' if args.partial else ('selected' if args.groups else 'all')
    dest = args.out / (kind + ('-paired.csv' if args.before else '-scores.csv'))
    # Scoring is CPU-bound. Preserve manifest order even when individual
    # worlds finish out of order, and send the index only once per chunk.
    check = partial(assess, out=args.out, before=args.before, expected=expected)
    if args.jobs == 1 or len(tasks) < 2:
        rows = list(map(check, sorted(tasks)))
    else:
        chunk = min(32, max(1, len(tasks) // (4 * args.jobs)))
        with concurrent.futures.ProcessPoolExecutor(max_workers=args.jobs) as workers:
            rows = list(workers.map(check, sorted(tasks), chunksize=chunk))
    if len({(r['binary'], r['policy'], r.get('before_binary')) for r in rows}) != 1:
        raise ValueError('mixed binaries or policies')
    with dest.open('w', newline='') as f:
        writer = csv.DictWriter(f, rows[0], lineterminator='\n')
        writer.writeheader()
        writer.writerows(rows)
    print(kind, len(rows), 'worlds', len({r['world_hash'] for r in rows}),
          'no picture', sum(r['first_us'] is None for r in rows),
          'freezes', sum(r['freezes'] for r in rows), 'issues', sum(bool(r['issues']) for r in rows))
    if any(r['issues'] for r in rows):
        raise SystemExit(2)


if __name__ == '__main__':
    main()
