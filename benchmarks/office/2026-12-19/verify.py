"""Verify the published artifacts. Optional CPU replays use only anonymous input."""
import argparse
import csv
import gzip
import hashlib
import json
import lzma
from pathlib import Path
from statistics import fmean
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
EXPECTED = json.loads((HERE / 'summary.json').read_text())
VERSIONS = ('v1', 'burst', 'candidate')
ARMS = ('first', 'holdout', 'timing', 'rng')


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def rows(path):
    with path.open(newline='', encoding='utf-8') as f:
        return list(csv.DictReader(f))


def unpack(name, work):
    with tarfile.open(HERE / f'{name}.tar.xz', 'r:xz') as data:
        for member in data:
            require(member.isfile() or member.isdir(), 'unexpected archive member')
            require(member.name.split('/')[0] == name, 'unexpected archive directory')
            data.extract(member, work, filter='data')
    return work / name


def verify(work):
    for line in (HERE / 'SHA256SUMS').read_text().splitlines():
        expected, name = line.split('  ', 1)
        require(sha(HERE / name) == expected, name)
    metrics = unpack('metrics', work)
    for name, digest in EXPECTED['sha256'].items():
        require(sha(metrics / name) == digest, name)
    cover = rows(metrics / 'coverage.csv')
    require(len(cover) == EXPECTED['archives'], 'incomplete archive index')
    for col, total in [('logs', 'log_members'), ('first_logs', 'logs'),
                       ('recordings', 'recording_members'), ('parts', 'excluded_parts')]:
        require(sum(int(r[col]) for r in cover) == EXPECTED[total], col)
    first = sum(int(r['first_recordings']) for r in cover)
    records = rows(metrics / 'sessions.csv')
    require(first == len(records) == EXPECTED['hosts'] + EXPECTED['controllers'], 'roles')
    require(all(r['complete'] == '1' for r in records), 'incomplete seed')
    for col in ('frames', 'views'):
        require(sum(int(r[col]) for r in records) == EXPECTED[col], col)
    pairs = rows(metrics / 'adjacent.csv')
    for group in rows(metrics / 'association.csv'):
        route, large = group['route'], group['prev_size'] == 'large'
        subset = [r for r in pairs if route in ('all', r['route'])
                  and (float(r['size_kb']) >= 100) == large]
        require(len(subset) == int(group['pairs']), 'pairs')
        require(sum(float(r['flight_ms']) > 40 for r in subset) ==
                int(group['next_inflight_40']), 'flight')
    print(f"Verified {len(cover)} archives, {first} recordings, {len(pairs)} adjacent pairs.")
    return metrics


def replay(repo, metrics):
    # The existing simulators read a gzip event stream. Rewrap without changing CSV bytes.
    digest = hashlib.sha256()
    with lzma.open(HERE / 'events.csv.xz') as raw, gzip.open(
            metrics / 'events.csv.gz', 'wb', compresslevel=1) as output:
        while block := raw.read(1048576):
            digest.update(block)
            output.write(block)
    require(digest.hexdigest() == EXPECTED['events_csv_sha256'], 'event stream')
    for name in ('sessions', 'paths', 'seconds', 'isolated', 'display'):
        (metrics / f'{name}.csv').unlink()  # Only temporary extracts.
    for script in ('simulate.py', 'display.py'):
        subprocess.run([sys.executable, '-B', repo / 'scripts/office-replay' / script,
                        metrics], check=True)
    for name in ('sessions.csv', 'paths.csv', 'seconds.csv', 'isolated.csv', 'display.csv'):
        require(sha(metrics / name) == EXPECTED['sha256'][name], name)
    print('Replayed five tables byte for byte.')


def motion_replay(repo, metrics, work):
    """Rebuild all 30 report rows, including pooled P95/P99 across held-out cases."""
    base = repo / 'docs/roadmap/evidence/2026-12-19/office/delivery'
    sys.path.insert(0, str(base))
    from review import emit, motion, response

    root = unpack('motion', work)
    items = {}
    for arm in ARMS:
        for route in ('hd', 'cross'):
            path = root / arm / route
            info = path / 'report'
            subprocess.run([sys.executable, '-B', base / 'review.py', route,
                            *(path / v for v in VERSIONS), info], check=True)
            for version in VERSIONS:
                current = [r for r in rows(info / 'motion.csv')
                           if r['version'] == version and r['action'] == 'switch']
                require(len(current) == 6, 'motion segments')
                latency = [r['response_us'] for r in response.rows(path / version, 60)
                           if r['action'] in ('Maximizing', 'Minimizing')]
                require(len(latency) == 720 and None not in latency, 'response coverage')
                paired = [float(r['db_worst_median_delta']) for r in rows(info / 'common.csv')
                          if r['version'] == version and version != 'v1']
                rates = [float(r['switch_wire_mbps']) for r in rows(info / 'detail.csv')
                         if r['version'] == version]
                items[arm, route, version] = current, latency, paired, rates
    result = []
    for arm in (*ARMS, 'all'):
        for route in ('hd', 'cross'):
            for version in VERSIONS:
                group = [items[key, route, version] for key in (ARMS if arm == 'all' else (arm,))]
                data, times, pairs, rates = [[v for part in group for v in part[i]]
                                              for i in range(4)]

                def total(column):
                    return sum(int(r[column]) for r in data)

                result.append(dict(
                    arm=arm, group=route, version=version, combinations=total('starts'),
                    min25=total('visible_ge25'), timely25=total('timely_ge25'),
                    in_band=total('visible_in_band'),
                    mean_fps=fmean(float(r['visible_mean_fps']) for r in data),
                    min_fps=min(int(r['visible_min']) for r in data),
                    p95=motion.quantile(times, .95)/1000, p99=motion.quantile(times, .99)/1000,
                    worst_gap=max(float(r['visible_longest_ms']) for r in data), mbps=fmean(rates),
                    delta50=min(float(r['all_db50_worst_delta']) for r in data),
                    delta_same50=min(pairs or [0])))
    computed = work / 'rebuilt.csv'
    emit(computed, result)
    require(sha(computed) == EXPECTED['sha256']['motion-full.csv'], 'motion results')
    print('Rebuilt 30 rows from 144 timelines byte for byte.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--replay', action='store_true')
    parser.add_argument('--motion', action='store_true')
    parser.add_argument('--repo', type=Path, default=HERE.parents[2])
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        metrics = verify(work)
        if args.replay:
            replay(args.repo.resolve(), metrics)
        if args.motion:
            motion_replay(args.repo.resolve(), metrics, work)


if __name__ == '__main__':
    main()
