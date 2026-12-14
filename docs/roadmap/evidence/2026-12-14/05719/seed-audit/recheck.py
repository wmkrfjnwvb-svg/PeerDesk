"""从仓库根目录只读核对两套基准和归档的实验。各行不跨种子抵消。"""
import csv
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
LAB = HERE.parent / 'link-evidence'
RUNS = HERE / 'runs'
COMPARE = runpy.run_path('scripts/paired-compare.py')
LOAD = COMPARE['load_strict']


def records(name):
    with (HERE / f'{name}.csv').open(encoding='utf-8', newline='') as stream:
        return list(csv.DictReader(stream))


def match(before, after):
    aligned = {k: before[k] for k in after}
    return {tuple(x.split()[:3]) for x in COMPARE['regressions'](aligned, after)}


def same(left, right):
    if left != right:
        raise ValueError(f'复核不一致 {left!s:.128} / {right!s:.128}')


def same_run(left, right):
    same(left.keys(), right.keys())
    for key, row in left.items():
        for name, value in row.items():
            if name != 'wall_ms':
                same((key, name, value), (key, name, right[key][name]))


def main():
    old = LOAD('crates/e2e/bench/ms144/baseline.csv')
    v1 = LOAD('crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv')
    base = LOAD(LAB / 'causal/expanded.csv')
    line = {k: r for k, r in base.items() if r['name'] == 'ms-05719'}
    subset = LOAD(LAB / 'queue/expanded.csv')
    same([len(old), len(v1), len(base), len(subset), len(line)], [144, 144, 144, 78, 12])
    same(len(match(old, v1)), 798)
    same(len(match(old, {k: base[k] for k in subset})), 457)
    same(len(match(old, base)), 776)
    same(match(old, base) - match(old, v1), set())
    same(match(v1, base), set())
    losses = match(old, line)
    same(len(losses), 136)
    same(losses, {('ms-05719', 'seed=' + r['seed'], r['metric']) for r in records('regressions')})
    for entry in records('experiments'):
        tag = entry['mode']
        rows = LOAD(RUNS / f'{tag}.csv') if tag != 'now' else line
        same(rows.keys(), line.keys())
        issues = match(old, rows)
        counts = [len(x) for x in (issues, losses & issues, losses - issues, issues - losses,
                                    match(line, rows), match(rows, line), match(v1, rows))]
        expected = [int(entry[k]) for k in ('frozen', 'unchanged_failures', 'removed',
                    'new_failed_metrics', 'vs_current_worse', 'vs_current_better', 'vs_v1_worse')]
        same(counts, expected)
    same_run(LOAD(RUNS / 'envelope-144.csv'), base)
    same_run(LOAD(RUNS / 'rechecked-144.csv'), base)
    same_run(LOAD(RUNS / 'fixed.csv'), LOAD(RUNS / 'plain.csv'))
    same_run(LOAD(RUNS / 'envelope-replay.csv'), LOAD(RUNS / 'plain.csv'))
    same_run(LOAD(RUNS / 'envelope-mixed.csv'), LOAD(LAB / 'guarded/candidate.csv'))
    print('实验,世界数,对冻结落后,对v1落后,对v1提升,对3357f39独立落后,对3357f39独立提升')
    for tag in ('rechecked-144', 'envelope-144', 'envelope-replay', 'newguard',
                'envelope-mixed', 'tail-report'):
        rows = LOAD(RUNS / f'{tag}.csv')
        same(rows.keys(), (base if tag.endswith('-144') else line).keys())
        print(tag, len(rows), len(match(old, rows)), len(match(v1, rows)),
              len(match(rows, {k: v1[k] for k in rows})), len(match(base, rows)),
              len(match(rows, {k: base[k] for k in rows})), sep=',')


if __name__ == '__main__':
    main()
