"""在仓库根目录运行。只读重算端点规则 × 后续链路随机位置的交叉对照。"""
import csv
from collections import Counter
from pathlib import Path
import runpy
import sys

HERE = Path(__file__).resolve().parent
CONTROL = HERE.parent / 'seed-audit'
LIB = runpy.run_path('scripts/paired-compare.py')
load = LIB['load_strict']
PAIRS = ('00', '01', '10', '11')


def read(path):
    with path.open(encoding='utf-8', newline='') as stream:
        return list(csv.DictReader(stream))


def require(ok, why):
    if not ok:
        raise ValueError(why)


def losses(base, case):
    paired = {key: base[key] for key in case}
    return {(event[1].split('=')[1], event[2]) for problem in LIB['regressions'](paired, case)
            for event in [problem.split()]}


def compare_run(base, case):
    for key, row in case.items():
        for k, value in row.items():
            if k != 'wall_ms':
                require(value == base[key][k], f'{key} {k} 和未干预版本不符')


def measures(row, metric):
    if '[' in metric:
        field, stage = metric[:-1].split('[')
        return row[field].split(';')[int(stage)]
    return row[metric]


def check_switches():
    rows = read(HERE / 'events.csv')
    by_id = {(r['boundary_us'], r['seed'], r['plan']): r for r in rows}
    require(len(rows) == len(by_id) == 28, '交叉对照不完整')
    for (when, seed, pair), row in by_id.items():
        require(when == row['first_us'] and row['pending'] == '0', '必须在空链路边界干预')
        require(row['count'] == row['expected'] == by_id[when, seed, pair[0]*2]['count'],
                '干预前随机位置不匹配')
        require(row['installed'] == by_id[when, seed, pair[1]*2]['count'], '安装位置不匹配')
        require(int(row['count']) == 2*int(row['packets']) - int(row['losses']), '抽签数不匹配')


def cross(when, base, trial, v1):
    variants = {p: load(HERE / f'{when}-{p}.csv') for p in PAIRS}
    reference = variants['00']
    expected = {'2', '4', '5', '8', '10', '12'} if when == 12499875 else {'5'}
    require({r['seed'] for r in reference.values()} == expected, '种子集合不符')
    for rows in variants.values():
        require(rows.keys() == reference.keys(), '场景不一致')
    compare_run(base, reference)
    compare_run(trial, variants['11'])
    results = {p: losses(v1, cases) for p, cases in variants.items()}
    require(not results['00'], '基准已有新的主线退步')
    archived = {(r['seed'], r['metric']) for r in read(CONTROL / 'tail-losses.csv')
                if r['seed'] in expected}
    require(results['11'] == archived, '无法复现上一轮的退步清单')
    labels = {(False, False): 'only_11', (True, False): 'also_01',
              (False, True): 'also_10', (True, True): 'also_both'}
    keys = {r['seed']: k for k, r in reference.items()}
    for seed, metric in sorted(archived, key=lambda x: (int(x[0]), x[1])):
        key = keys[seed]
        label = labels[tuple((seed, metric) in results[p] for p in ('01', '10'))]
        yield dict(at_us=when, seed=seed, metric=metric, v1=measures(v1[key], metric),
                   **{p: measures(variants[p][key], metric) for p in PAIRS}, group=label)


def main():
    check_switches()
    base = load(CONTROL / 'runs/envelope-144.csv')
    trial = load(CONTROL / 'runs/tail-report.csv')
    v1 = load('crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv')
    writer = None
    for when in (12499875, 21499785):
        rows = list(cross(when, base, trial, v1))
        if writer is None:
            writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]), lineterminator='\n')
            writer.writeheader()
        writer.writerows(rows)
        print(when, dict(Counter(r['group'] for r in rows)), file=sys.stderr)
    plain, tail = [load(HERE / f'split-{tag}.csv') for tag in ('envelope', 'prefix')]
    require(len(plain) == len(tail) == 12 and plain.keys() == tail.keys(), '独立流复验缺场')
    bad = losses(plain, tail)
    improved = losses(tail, plain)
    print('layout 2-loss-first', len(bad), len(improved), 'bytes',
          sum(int(tail[k]['sent_bytes']) - int(plain[k]['sent_bytes']) for k in plain),
          file=sys.stderr)


if __name__ == '__main__':
    main()
