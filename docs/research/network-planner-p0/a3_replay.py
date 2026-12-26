"""T26 桌面 A3 固定组复验（Linux）。

按 full.md 构建 desktop_metrics、population，再在本脚本所在目录运行
python3 -B a3_replay.py OUT --binary SIM --population-bin GEN --size 430 --jobs 2
先核对拥挤 Wi-Fi，再核对 20 场，再扩展到 430 场。创建 OUT/PAUSE 可暂停新任务。
加 --verify 只校验已有输出。退出 2 表示相对门槛未通过。绝对门槛另看 summary。
"""
import argparse
from collections import Counter
from concurrent.futures import ProcessPoolExecutor, as_completed
import csv
import fcntl
import gzip
from itertools import zip_longest
import json
import os
from pathlib import Path
import subprocess
import time

import gate60
import replay_suite as suite
from replay import ARCHIVE, read, sha, write

KEY = '867fdff5cb946444'
BASE = 'scroll,anticipate,next,small-tail,bridge,spacing,defer-probe'
ON = BASE + ',burst-tail'
T25 = 'b4d25576e014dfb45032f491a594f322209c1a17f4355ab42533935cbb20d335'
T26 = '74656f84c8ca25b5b970e3096de00386149b39a961ff987f8207976ac353e50d'


def require(valid, message):
    if not valid:
        raise ValueError(message)


def history():
    def load(file, count, policy, binary):
        with gzip.open(ARCHIVE / 'evidence' / file, 'rt', newline='') as stream:
            rows = list(csv.DictReader(stream))
        indexed = {r['case']: r for r in rows}
        require(len(rows) == len(indexed) == count, file)
        for r in rows:
            require(r['binary'] == binary and r['policy'] == policy and r['case'] == r['world_hash']
                    and r['temporal'] == '1' and r['group'] == 'population', r['case'])
        return indexed
    old = load('t24-a3.csv.gz', 430, BASE, T25)
    trial = load('t26-first20.csv.gz', 20, ON, T26)
    list(gate60.check({k: old[k] for k in trial}, trial))
    require(read(ARCHIVE / 'evidence/t26-single.csv')[-1] == trial[KEY], 'known trial differs')
    return old, trial


def compare_archive(actual, archived):
    for key, value in actual.items():
        if key not in ('binary', 'before_binary') and value != archived[key]:
            raise ValueError(f"{actual['case']} historical mismatch {key}: {value!r} vs {archived[key]!r}")


def clean(rows):
    rows = list(rows)
    return (sum(int(r['b_freezes']) - int(r['a_freezes']) for r in rows) > 0
            and all(not r['issues'] and int(r['a_sent_bytes']) <= int(r['b_sent_bytes'])
                    and not any(int(r[k]) for k in ['capture_later', 'capture_lower', 'capture_lost'])
                    for r in rows))


def inputs(args, old):
    folder = args.out / 'inputs'
    if not folder.exists() and not args.verify:
        pending = args.out / ('pending-' + str(time.time_ns()))
        subprocess.run([args.population_bin, '--out', pending], check=True)
        pending.rename(folder)
    rows = read(folder / 'index.csv')
    require('manifest_hash f4715d52504e37a7' in (folder / 'manifest.txt').read_text().splitlines(),
            'manifest')
    require(len(rows) == 430 and len({r['cell'] for r in rows}) == 94 and
            {r['world_hash'] for r in rows} == old.keys(), 'index')
    for key, row in old.items():
        path = folder / (key + '.world')
        require(sha(path) == row['input'] and suite.use_temporal(path), 'input ' + key)


def as_csv(row):
    return {k: '' if v is None else str(v) for k, v in row.items()}


def need_local(old, meta, known):
    return known or any(meta[label] != old[label + '_sha'] for label in ('frames', 'phases'))


def to_history(pair, old):
    # 主表基线统一为历史 T25，独立双跑的两份本机身份另存。
    require(pair['before_frames'] == old['frames_sha'], 'before_frames mismatch')
    require(pair['before_phases'] == old['phases_sha'], 'before_phases mismatch')
    return dict(pair, before_binary=old['binary'])


def run_case(args, old, known):
    key = old['case']
    task = 'population', key, args.out / 'inputs' / (key + '.world')
    pause = args.out / 'PAUSE'
    off, on = args.out / 'off', args.out / 'on'

    def collect(policy, out, reference):
        while not args.verify and pause.exists():
            time.sleep(1)
        if not args.verify:
            suite.replay(args.binary, args.digest, policy, task, out, pause)
        identity = dict(binary=args.digest, policy=policy, temporal=True, input=old['input'])
        meta = suite.checked(out / 'population' / key, identity)
        if reference:
            for label in ('frames', 'phases'):
                require(meta[label] == reference[label + '_sha'], f'{key} {out} {label} digest mismatch')
        return meta

    if known:
        collect(BASE, off, old)
    candidate = collect(ON, on, known)
    independent = need_local(old, candidate, bool(known))
    if independent and not known:
        collect(BASE, off, old)
    # 两表 SHA-256 均相同时直接从这些文件复算 T25 指标，不生成虚构的关闭侧 manifest。
    reference = off if independent else on
    before = as_csv(suite.assess(task, reference, None, {}))
    compare_archive({k: v for k, v in before.items() if k not in ('issues', 'matched', 'policy')}, old)
    after = as_csv(suite.assess(task, on, reference, {}))
    if known:
        compare_archive(after, known)
    return before if independent else None, after


def first_delta(out, key):
    a, b = (read(out / d / 'population' / key / 'frames.csv') for d in ('off', 'on'))
    for n, (x, y) in enumerate(zip_longest(a, b), 2):
        if x != y:
            return dict(case=key, line=n, before=x, after=y)


def checkpoint(out, results, archived):
    size = len(results)
    local = {b['case']: b for b, _ in results if b}
    paired = {a['case']: a for b, a in results if b}
    list(gate60.check(local, paired))
    write(out / f'local-base-{size}.csv', list(local.values()))
    write(out / f'local-pairs-{size}.csv', list(paired.values()))
    trial = {r['case']: to_history(r, archived[r['case']]) for _, r in results}
    old = {k: archived[k] for k in trial}
    sources = [dict(case=k, reference=old[k]['binary'], local_off=local[k]['binary'] if k in local else '',
                    method='replayed' if k in local else 'identical by both digests') for k in trial]
    for name, rows in [('sources', sources), ('pairs', list(trial.values()))]:
        dest = out / f'{name}-{size}.csv'
        write(dest, rows)
        dest.with_suffix('.csv.gz').write_bytes(gzip.compress(dest.read_bytes(), mtime=0))
    gate = Counter()
    for row in gate60.check(old, trial):
        row.pop('group')
        gate.update(row)
    columns = ('matched faster later lost b_freezes a_freezes capture_earlier capture_later '
               'capture_higher capture_lower capture_added capture_lost b_sent_bytes a_sent_bytes')
    totals = {key: sum(int(r[key]) for r in trial.values()) for key in columns.split()}
    changed = [r for r in trial.values() if r['same_output'] == '0']
    passed = clean(trial.values())
    summary = dict(independent_off=len(local), gate=gate, totals=totals, relative_pass=passed,
                   first_frames=[first_delta(out, r['case']) for r in changed],
                   changed=[r['name'] for r in changed])
    (out / f'summary-{size}.json').write_text(json.dumps(summary, indent=2) + '\n')
    print(size, dict(gate), totals, summary['changed'], 'relative_pass', passed, flush=True)
    if not passed:
        raise SystemExit(2)


def stage(args, keys, old, known, done):
    with ProcessPoolExecutor(max_workers=args.jobs) as pool:
        futures = [pool.submit(run_case, args, old[k], known.get(k)) for k in keys if k not in done]
        try:
            for future in as_completed(futures):
                before, after = future.result()
                done[after['case']] = before, after
                print(len(done), after['name'], after['same_output'], after['issues'], flush=True)
        except BaseException:
            for future in futures:
                future.cancel()
            raise
    require(sha(args.binary) == args.digest, 'binary changed')
    checkpoint(args.out, [done[k] for k in keys], old)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--population-bin', type=Path, required=True)
    parser.add_argument('--size', type=int, choices=[1, 20, 430], default=1)
    parser.add_argument('--jobs', type=int, default=1)
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error('--jobs must be positive')
    record = args.out / 'binary.json'
    if args.verify and not record.is_file():
        parser.error('--verify requires an existing binary.json')
    args.out.mkdir(exist_ok=True, parents=True)
    args.binary = args.binary.resolve()
    args.population_bin = args.population_bin.resolve()
    for k in list(os.environ):
        if k.startswith('PEERDESK_') or k == 'TILE_DROP':
            del os.environ[k]
    old, known = history()
    args.digest = sha(args.binary)
    provenance = dict(sim=args.digest, generator=sha(args.population_bin), t25=T25, t26=T26)
    print(provenance, flush=True)
    with (args.out / 'run.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.verify or record.exists():
            require(json.loads(record.read_text()) == provenance, 'mixed binaries')
        else:
            record.write_text(json.dumps(provenance, indent=2) + '\n')
        inputs(args, old)
        done = {}
        for keys in [[KEY], list(known), list(old)]:
            stage(args, keys, old, known, done)
            if len(keys) == args.size:
                break


if __name__ == '__main__':
    main()
