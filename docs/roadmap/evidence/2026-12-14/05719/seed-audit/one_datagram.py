"""从仓库根目录运行，PYTHONPATH=scripts。仅检查此目录中的单包离线实验。"""
import sys
from pathlib import Path

from line_waits import current, read, save, waits


def expect(condition, message):
    if not condition:
        raise ValueError(message)


def arrival(folder, key):
    if key.startswith('f'):
        r = next(r for r in read(folder / 'feedback.csv') if r['seq'] == key[1:])
        return r['processed_us']
    return next((r['arrived_us'] for r in read(folder / 'arrivals.csv')
                 if r['seq'] == key[1:]), 'NA')


def verify(old, new, key, spec):
    lines = new.with_suffix('.log').read_text().splitlines()
    selected = [s for s in lines if s.startswith('observe,')]
    if spec == '-':
        expect(not selected, '空对照命中了包')
        for path in old.glob('*.csv'):
            expect(path.read_bytes() == (new / path.name).read_bytes(), str(path))
        return 'NA'
    expect(len(selected) == 1 and selected[0].startswith(f'observe,{spec},true,true,'),
           f'{key} 未唯一命中原来丢失的数据报')
    backward = key.startswith('f')
    path = 'feedback.csv' if backward else 'pacing.csv'
    stamp = 'generated_us' if backward else 'at_us'
    for folder in (old, new):
        r = next(r for r in read(folder / path) if r['seq'] == key[1:])
        direction = '1,0' if backward else '0,1'
        expect(spec == f"{direction},{r[stamp]},{r['wire_bytes']}", key)
    expect(arrival(old, key) == 'NA' and arrival(new, key) != 'NA', key)
    return arrival(new, key)


def result(root, reference, key, spec):
    seed = reference['seed']
    old = root / 'now' / f's{seed}'
    new = root / 'loss' / key
    at = verify(old, new, key, spec)
    packets, shown, _, _ = current(new)
    before, original, _, _ = current(old)
    if spec != '-':
        time = int(spec.split(',')[2])
        expect([p for p in before if p[1] <= time] == [p for p in packets if p[1] <= time],
               f'{key} 在干预前已经分歧')
    target = int(reference['change_us'])
    changes = [int(x['at_us']) for x in read(new / 'opportunities.csv')
               if x['source_changed'] == 'true']
    expect(changes == [int(x['at_us']) for x in read(old / 'opportunities.csv')
                       if x['source_changed'] == 'true'], key)
    expect(min(s for s in original if s[1] >= target)[0] == int(reference['display_us']), key)
    display, capture, frame = min(s for s in shown if s[1] >= target)
    peak, change, *_ = max(waits(changes, shown))
    return dict(seed=seed, restored=key, arrived_or_processed_us=at, change_us=target,
                original_wait_us=reference['wait_us'], new_wait_us=display-target,
                new_capture_us=capture, new_display_us=display, new_frame=frame,
                new_max_us=peak, max_change_us=change,
                delta_sent_B=sum(p[3] for p in packets)-sum(p[3] for p in before),
                delta_retries=sum(p[2] == 'rtx' for p in packets)-sum(p[2] == 'rtx' for p in before))


def run(folder, output):
    here = Path(__file__).parent
    refs = {r['seed']: r for r in read(here / 'waits.csv') if r['version'] == 'now'}
    trials = (here / 'interventions.txt').read_text().splitlines()
    rows = []
    for trial in trials:
        seed, key, spec = trial.split()
        rows.append(result(folder, refs[seed], key, spec))
    save(output, rows)


if __name__ == '__main__':
    run(Path(sys.argv[1]), Path(sys.argv[2]))
