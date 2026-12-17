"""从已有启动日志筛选关键帧只缺末片的时点，输出到标准输出。"""
import csv
import sys
from collections import defaultdict
from pathlib import Path

def rows(d, k):
    with (d / (k + '.csv')).open(encoding='utf8') as source:
        return list(csv.DictReader(source))

def scan(d):
    frames = {r['frame_id']: r for r in rows(d, 'frames') if r['key'] == 'true'}
    arrivals = {p['seq']: int(p['arrived_us']) for p in rows(d, 'arrivals') if p['arrived_us'] != 'NA'}
    packets = defaultdict(list)
    for p in rows(d, 'pacing'):
        if p['frame'] in frames:
            packets[p['frame']].append((p['kind'], p['fragment'], arrivals.get(p['seq'])))
    for fb in rows(d, 'feedback'):
        if fb['reason'] != 'received' or not fb['nacks'] or '|' in fb['nacks'] or ('|' in fb['progress']):
            continue
        key, last = fb['nacks'].split(':')
        if key not in frames or not fb['progress']:
            continue
        t = int(fb['generated_us'])
        parts = packets[key]
        count = sum((k == 'original' for k, _, _ in parts))
        if int(last) != count - 1 or fb['progress'] != f'{key}:{last}':
            continue
        obs = sorted((a for k, _, a in parts if k == 'original' and a is not None and (a <= t)))
        if len(obs) != count - 1 or len(obs) < 2:
            continue
        if any((k != 'original' and a is not None and (a <= t) for k, f, a in parts)):
            continue
        age = t - obs[-1]
        if age >= 10000:
            continue
        limit = min(10000, max((b - a for a, b in zip(obs, obs[1:]))))
        upcoming = min((a for k, _, a in parts if a is not None and a > t), default=None)
        wait = upcoming - t if upcoming else None
        yield (d.name, key, t, count, age, limit, wait, int(fb['scheduled'] != ''), int(frames[key]['link_lost']))
if __name__ == '__main__':
    writer = csv.writer(sys.stdout, lineterminator='\n')
    writer.writerow('world frame at size age max_gap next_wait rtx loss'.split())
    for table in sorted(Path(sys.argv[1]).glob('*/frames.csv')):
        writer.writerows(scan(table.parent))
