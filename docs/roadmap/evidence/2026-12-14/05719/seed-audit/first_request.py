"""在第一处分歧之前核实回执序号、帧号、缺口和实际出队。"""
from pathlib import Path
import sys

from line_waits import current, first_difference, read, save, waits


def first_report(before, after):
    for a, b in zip(read(before / 'feedback.csv'), read(after / 'feedback.csv')):
        if a['scheduled'] != b['scheduled']:
            if any(a[c] != b[c] for c in a if c != 'scheduled'):
                raise ValueError('调度差异之前的反馈已不同')
            return a, b
    return None


def audit(base, candidate, baseline, case):
    seed = case['seed']
    original = base / f's{seed}'
    changed = candidate / f's{seed}'
    if (changed / 'phases.txt').read_text().split()[-1] != case['fingerprint']:
        raise ValueError(f'种子 {seed} 指纹不匹配')
    before, after = first_report(original, changed)
    wire, shown, _, _ = current(changed)
    packet = first_difference(current(original)[0], wire)
    if int(before['processed_us']) > min(packet['frozen_us'], packet['current_us']):
        raise ValueError(f'种子 {seed} 在反馈前已经分歧')
    packet = {k.replace('frozen_', 'before_').replace('current_', 'after_'): v
              for k, v in packet.items()}
    actions = [int(r['at_us']) for r in read(changed / 'opportunities.csv')
               if r['source_changed'] == 'true']
    peak, start, capture, display, frame = max(waits(actions, shown))
    if f'{peak / 1000:.1f}' != case['max_wait_ms']:
        raise ValueError(f'种子 {seed} 等待与批量表不符')
    switch = min(d for d, c, _ in shown if c >= 10999890) - 10999890
    return dict(seed=seed, baseline=baseline, feedback=before['seq'], at_us=before['processed_us'],
                progress=before['progress'], before=before['scheduled'], after=after['scheduled'],
                **packet, switch_us=switch, max_us=peak, start_us=start, capture_us=capture,
                displayed_us=display, frame=frame)


def run(root, dest):
    cases = read(Path(__file__).parent / 'runs/tail-report.csv')
    results = []
    for case in sorted(cases, key=lambda r: int(r['seed'])):
        seed = case['seed']
        if seed not in ('2', '4', '5', '8', '10', '12'):
            continue
        results.append(audit(root / 'now', root / 'prefix', 'now', case))
        if seed in ('5', '8'):
            trial = root / 'tail' / f's{seed}-cut'
            current_case = root / 'prefix' / f's{seed}'
            if current(trial)[:3] != current(current_case)[:3]:
                raise ValueError(f'种子 {seed} 出队、显示或编码帧数不一致')
            for name in ('pacing.csv', 'feedback.csv', 'arrivals.csv'):
                if (trial / name).read_bytes() != (current_case / name).read_bytes():
                    raise ValueError(f'种子 {seed} 单轮与通用规则的 {name} 不同')
    save(dest, results)


if __name__ == '__main__':
    run(Path(sys.argv[1]), Path(sys.argv[2]))
