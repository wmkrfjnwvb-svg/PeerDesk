"""离线重建原 ms144 连续输入的显示等待。只读冻结诊断日志及 trace --departures 文件。"""
import argparse
from bisect import bisect_left
from collections import Counter
import csv
from itertools import zip_longest
from pathlib import Path
import runpy

from quiet_receipt import inspect


def waits(changes, shown):
    """时间相同的画面先显示、再采集。第一幅单列，等待中合并后续变化。"""
    i = 0
    first = True
    for display, capture, frame in sorted(shown):
        if i == len(changes) or capture < changes[i]:
            continue
        if not first:
            yield display - changes[i], changes[i], capture, display, frame
        first = False
        i = bisect_left(changes, display, lo=i + 1)


def locate(shown, start, end, milliseconds):
    """按归档精度返回全部可能的实显。不能从毫秒取整反推唯一一张清晰帧。"""
    if milliseconds in ('0', '-'):
        return []
    return [s for s in shown if start <= s[0] < end
            and f'{(s[0] - start) / 1000:.0f}' == milliseconds]


def traffic(packets, summary):
    sums = Counter()
    retries = 0
    for index, (seq, _, kind, size) in enumerate(packets):
        if seq != index or kind not in ('probe', 'parity', 'rtx', 'original'):
            raise ValueError(f'出队记录有缺口或类型异常 {index}')
        sums[kind] += size
        retries += kind == 'rtx'
    if (sum(sums.values()), retries, sums['probe']) != tuple(
            int(summary[k]) for k in ('sent_bytes', 'retransmitted', 'probe_bytes')):
        raise ValueError('交网字节、重传数或探测用量与批量表不一致')
    return sums


def release(frame, frames, packets, arrivals):
    """按实际触发实显的帧号找包。晚到和窗口内未观察到分列。"""
    picture = next((r for r in frames if int(r['frame_id']) == frame), None)
    if picture is None or picture['trigger_frame'] == 'NA' or picture['shown_us'] == 'NA':
        raise ValueError(f'第 {frame} 帧没有实显触发记录')
    trigger = picture['trigger_frame']
    at = int(picture['shown_us'])
    batch = [p for p in packets if p['frame'] == trigger and p['kind'] != 'probe']
    if not batch:
        raise ValueError(f'第 {trigger} 帧没有出队记录')
    counts = Counter()
    same = []
    for packet in batch:
        seq = packet['seq']
        arrived = arrivals.get(seq)
        if arrived == at:
            same.append(seq)
        group = 'retry' if packet['kind'] == 'rtx' else 'initial'
        status = 'missing' if arrived is None else 'late' if arrived > at else 'in_time'
        counts[group + '_' + status] += 1
    return dict(trigger=trigger, arrival_at_display=' '.join(same),
                initial_in_time=counts['initial_in_time'], initial_missing=counts['initial_missing'],
                initial_late=counts['initial_late'], retry_in_time=counts['retry_in_time'],
                retry_missing=counts['retry_missing'], retry_late=counts['retry_late'],
                retry_times_us=' '.join(p['at_us'] for p in batch if p['kind'] == 'rtx'))


def read(path):
    with path.open(encoding='utf-8', newline='') as stream:
        return list(csv.DictReader(stream))


def save(path, records):
    if not records:
        return
    with path.open('x', encoding='utf-8', newline='') as stream:
        writer = csv.DictWriter(stream, fieldnames=list(records[0]), lineterminator='\n')
        writer.writeheader()
        writer.writerows(records)


def old_packet(kind, frame):
    if kind.startswith('Probe('):
        return 'probe'
    if kind == 'Retransmit':
        return 'rtx'
    if kind == 'Media':
        return 'parity' if frame == '0' else 'original'
    raise ValueError(kind)


def frozen(path):
    """93aaefc-observe.patch 的列号只适用于该补丁。空编码不占用帧号。"""
    packets, captures, shown, measures = [], {}, [], []
    with path.open(encoding='utf-8', newline='') as stream:
        for r in csv.reader(stream):
            if r[0] == 'E' and int(r[11]):
                captures[int(r[1])] = int(r[2])
            elif r[0] == 'D':
                frame = int(r[1])
                shown.append((int(r[2]), captures[frame], frame))
            elif r[0] == 'S':
                packets.append((int(r[1]), int(r[3]), old_packet(r[5], r[2]), int(r[4])))
            elif r[0] == 'M':
                measures.append((int(r[1]), int(r[2])))
    return packets, shown, len(captures), measures


def current(folder):
    packets = [(int(r['seq']), int(r['at_us']), r['kind'], int(r['wire_bytes']))
               for r in read(folder / 'pacing.csv')]
    frames = read(folder / 'frames.csv')
    shown = [(int(r['shown_us']), int(r['captured_us']), int(r['frame_id']))
             for r in frames if r['shown_us'] != 'NA']
    measures = [(int(r['id']), int(r['at_us'])) for r in read(folder / 'measures.csv')
                if r['probe'] == 'false']
    return packets, shown, len(frames), measures


def boundaries(folder):
    start = 0
    with (folder / 'phases.txt').open(encoding='utf-8') as stream:
        phases = list(csv.reader(stream, delimiter='\t'))[1:-1]
    for row, phase in zip(read(folder / 'freshness.csv'), phases, strict=True):
        end = int(row['end_us'])
        if phase[1] == 'Idle':
            yield start, end
        start = end


def sharp_rows(folder, shown, row):
    for index, ((start, end), ms) in enumerate(zip(
            boundaries(folder), row['sharp_ms'].split(';'), strict=True)):
        candidates = locate(shown, start, end, ms)
        if ms not in ('0', '-') and not candidates:
            raise ValueError(f'{folder} 静止段 {index} 找不到 {ms} ms 对应显示')
        yield dict(phase=index, start_us=start, end_us=end, sharp_ms=ms,
                   candidates=len(candidates),
                   ids=' '.join(str(x[2]) for x in candidates),
                   captures_us=' '.join(str(x[1]) for x in candidates),
                   displays_us=' '.join(str(x[0]) for x in candidates))


def checked_row(values, row, changes):
    packets, shown, frames, measures = values
    if frames != int(row['frames']):
        raise ValueError('编码帧数与批量表不符')
    duration, since, capture, display, frame = max(waits(changes, shown))
    if f'{duration / 1000:.1f}' != row['max_wait_ms']:
        raise ValueError(f'输入重放与归档最大等待不一致 {duration} {row["max_wait_ms"]}')
    sums = traffic(packets, row)
    return dict(first_measure_us=next((at for i, at in measures if i == 1), None),
                first_probe_us=next((at for _, at, k, _ in packets if k == 'probe'), None),
                frames=frames, shown=len(shown), wait_us=duration, change_us=since,
                capture_us=capture, display_us=display, frame=frame,
                before_capture_us=capture - since, after_capture_us=display - capture,
                **{key + '_B': sums[key] for key in ('original', 'parity', 'rtx', 'probe')})


def releases(folder, identity, longest, sharp):
    frames = read(folder / 'frames.csv')
    packets = read(folder / 'pacing.csv')
    arrivals = {r['seq']: int(r['arrived_us']) for r in read(folder / 'arrivals.csv')}
    reports = read(folder / 'feedback.csv')
    checks = [('wait', longest['frame'], longest['change_us'])]
    for row in sharp:
        if row['candidates'] == 1:
            checks.append((f"sharp_ms[{row['phase']}]", int(row['ids']), row['start_us']))
    for metric, frame, start in checks:
        evidence = release(frame, frames, packets, arrivals)
        tag = evidence['trigger'] + ':'
        requested = [r for r in reports if any(n.startswith(tag) for n in r['nacks'].split('|'))]
        first = requested[0] if requested else None
        displayed = next(f for f in frames if int(f['frame_id']) == frame)
        yield dict(**identity, metric=metric, frame=frame, start_us=start,
                   captured_us=displayed['captured_us'], shown_us=displayed['shown_us'],
                   first_nack_us=first['generated_us'] if first else None,
                   first_nack_processed_us=first['processed_us'] if first else None, **evidence)


def first_difference(before, after):
    missing = (None, None, None, None)
    for old, new in zip_longest(before, after, fillvalue=missing):
        if old != new:
            return dict(seq=old[0] if old[0] is not None else new[0],
                        frozen_us=old[1], current_us=new[1],
                        frozen_kind=old[2], current_kind=new[2],
                        frozen_B=old[3], current_B=new[3])
    return None


def paired(root, old, new, output):
    summary, phases, timeouts, divergence, triggers = [], [], [], [], []
    for key, before in sorted(old.items(), key=lambda item: int(item[1]['seed'])):
        seed = before['seed']
        identity = dict(seed=seed, world_hash=key)
        folder = root / 'now' / f's{seed}'
        changes = [int(r['at_us']) for r in read(folder / 'opportunities.csv')
                   if r['source_changed'] == 'true']
        packets = {}
        for version, row in [('frozen', before), ('now', new[key])]:
            src = root / version / f's{seed}'
            if (src / 'phases.txt').read_text().split()[-1] != row['fingerprint']:
                raise ValueError(f'{src} 指纹不一致')
            values = frozen(src.with_suffix('.log')) if version == 'frozen' else current(src)
            packets[version] = values[0]
            summary.append(dict(**identity, version=version, **checked_row(values, row, changes)))
            sharp = list(sharp_rows(folder, values[1], row))
            phases.extend(dict(**identity, version=version, **r) for r in sharp)
            if version == 'now':
                triggers.extend(releases(folder, identity, summary[-1], sharp))
        timeouts.extend(inspect(folder, dict(**identity, fingerprint=new[key]["fingerprint"])))
        delta = first_difference(packets['frozen'], packets['now'])
        if delta is not None:
            divergence.append(dict(**identity, **delta))
    for name, records in [('waits', summary), ('sharp', phases), ('timeouts', timeouts),
                          ('first-packet', divergence), ('releases', triggers)]:
        save(output / (name + '.csv'), records)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('root', 'baseline', 'candidate', 'output'):
        parser.add_argument(name, type=Path)
    parser.add_argument('--name', required=True)
    args = parser.parse_args()
    lib = runpy.run_path(str(Path(__file__).with_name('paired-compare.py')))

    def line(file):
        return {k: r for k, r in lib['load_strict'](file).items() if r['name'] == args.name}

    old, new = line(args.baseline), line(args.candidate)
    if not old or len({r['seed'] for r in old.values()}) != len(old):
        parser.error('缺少该线路或种子重复')
    list(lib['regressions'](old, new))
    args.output.mkdir(exist_ok=True)
    paired(args.root, old, new, args.output)


if __name__ == '__main__':
    main()
