"""仅检查 ms-05719 第一次切窗。到达时刻只能离线核对，不能作为在线发送决策。"""
from pathlib import Path
import sys

from line_waits import current, read, save, waits


def indexes(entries, frame):
    return [int(e.split(':')[1]) for e in entries.split('|') if e.startswith(frame + ':')]


def first_round(folder, seed):
    frames = read(folder / 'frames.csv')
    frame = next(f for f in frames if f['captured_us'] == '10999890')['frame_id']
    report = next(r for r in read(folder / 'feedback.csv') if indexes(r['scheduled'], frame))
    originals = {int(p['fragment']): p for p in read(folder / 'pacing.csv')
                 if p['frame'] == frame and p['kind'] == 'original'}
    arrivals = {r['seq']: int(r['arrived_us']) for r in read(folder / 'arrivals.csv')}
    wire = dict(x.split(':') for x in report['arrivals'].split('|'))
    last = max(i for i, p in originals.items() if wire.get(p['seq'], 'NA') != 'NA')
    missing = indexes(report['nacks'], frame)
    scheduled = indexes(report['scheduled'], frame)
    tail = [i for i in scheduled if i > last]
    generated = int(report['generated_us'])
    processed = int(report['processed_us'])
    times = [arrivals.get(originals[i]['seq']) for i in tail]
    if any(t is not None and t <= generated for t in times):
        raise ValueError(f'种子 {seed} 首反馈前已收到尾部原片')
    return dict(seed=seed, frame=frame, report=report['seq'], generated_us=generated,
                processed_us=processed, last_in_report=last, requested=len(missing),
                scheduled=len(scheduled), scheduled_tail=len(tail),
                arrived_before_processing=sum(t is not None and t <= processed for t in times),
                arrived_later=sum(t is not None and t > processed for t in times),
                never_seen=times.count(None),
                unseen_ids=' '.join(str(i) for i, t in zip(tail, times) if t is None),
                original_queued=sum(int(p['at_us']) > processed for p in originals.values()))


def outcome(folder, seed, variant, ref):
    base = folder / 'now' / f's{seed}'
    source = base if variant == 'base' else folder / 'tail' / f's{seed}-{variant}'
    if variant != 'base':
        hits = [s for s in source.with_suffix('.log').read_text().splitlines()
                if s.startswith('tail,')]
        end = '65535' if variant == '65535' else ref['last_in_report']
        wanted = f"tail,{ref['processed_us']},{ref['frame']},{end},"
        if len(hits) != 1 or not hits[0].startswith(wanted):
            raise ValueError(f'单轮干预未唯一命中 {wanted}')
        if variant == '65535':
            for path in base.glob('*.csv'):
                if path.read_bytes() != (source / path.name).read_bytes():
                    raise ValueError(f'空对照未对齐 {path}')
    actions = [int(r['at_us']) for r in read(source / 'opportunities.csv')
               if r['source_changed'] == 'true']
    wire, shown, _, _ = current(source)
    frame = next(f for f in read(source / 'frames.csv') if f['frame_id'] == ref['frame'])
    report = next(r for r in read(source / 'feedback.csv') if r['seq'] == ref['report'])
    wait = min(d for d, c, _ in shown if c >= 10999890) - 10999890
    return dict(seed=seed, variant=variant, frame=ref['frame'],
                first_retries=len(indexes(report['scheduled'], ref['frame'])),
                frame_retry_B=frame['retry_bytes'], switch_wait_us=wait,
                max_wait_us=max(waits(actions, shown))[0],
                sent_B=sum(p[3] for p in wire), retries=sum(p[2] == 'rtx' for p in wire),
                fingerprint=(source / 'phases.txt').read_text().split()[-1])


def run(root, dest):
    summary = [first_round(root / 'now' / f's{n}', n) for n in range(1, 13)]
    save(dest / 'switch.csv', summary)
    if (root / 'tail/s8-cut/phases.txt').is_file():
        save(dest / 'one-round.csv', [outcome(root, n, tag, summary[n-1]) for n in (5, 8)
                                      for tag in ('base', '65535', 'cut')])


if __name__ == '__main__':
    run(Path(sys.argv[1]), Path(sys.argv[2]))
