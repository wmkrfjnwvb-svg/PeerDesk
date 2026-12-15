"""只复验 ms-05719 的链路抽签。基础数据是每包出队与到达日志，线上算法不得读入。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from bisect import bisect_right
import csv
from pathlib import Path
import subprocess
import os

from recheck import HERE, CONTROL, read, require

MASK = (1 << 64) - 1
MEDIA = Path('crates/e2e/bench/ms144/worlds')
WORLDS = {int(r['seed']): MEDIA / (r['world_hash'] + '.world')
          for r in read(CONTROL / 'runs/tail-report.csv')}
SEEDS = (2, 4, 5, 8, 10, 12)


def draw(seed, position):
    x = (seed + position * 0x9e3779b97f4a7c15) & MASK
    x = ((x ^ (x >> 30)) * 0xbf58476d1ce4e5b9) & MASK
    x = ((x ^ (x >> 27)) * 0x94d049bb133111eb) & MASK
    return (x ^ (x >> 31)) % 1000


def events(src):
    arrived = {p['seq']: int(p['arrived_us']) for p in read(src / 'arrivals.csv')}
    video = [(int(p['at_us']), 0, int(p['seq']), arrived.get(p['seq'])) for p in read(src / 'pacing.csv')]
    feedback = [(int(p['generated_us']), 1, int(p['seq']),
                 None if p['processed_us'] == 'NA' else int(p['processed_us']))
                for p in read(src / 'feedback.csv')]
    return sorted(video + feedback)


def check_trace(src, seed, mode, switch=None):
    scenario = WORLDS[seed].read_text().splitlines()
    require('rng_layout 1' in scenario and f'seed {seed}' in scenario, '只允许原布局')
    links = [dict(item.split('=') for item in line.split()[1:]) for line in scenario if line.startswith('link.')]
    for link in links:
        require(all(link[x] == '-' for x in ('spikes', 'doze', 'busy'))
                and link['fifo_jitter'] == link['batch_us'] == '0' and link['up'] == '1',
                '不能把双抽签假设用于其他路径')
    times = [int(link['at']) for link in links]
    captures = [int(r['at_us']) for r in read(src / 'opportunities.csv')]
    wire = events(src)
    position = lost = naive_errors = 0
    for stamp, reverse, seq, arrived in wire:
        if switch and stamp >= switch[0]:
            require(position == switch[1], '原随机位置不匹配')
            position, switch = switch[2], None
        step = bisect_right(captures, stamp) - 1
        require(step >= 0, '首次采集前出现数据报')
        actual = links[bisect_right(times, captures[step]) - 1]
        nominal = links[bisect_right(times, stamp) - 1]
        position += 1
        sample = draw(seed, position)
        missing = arrived is None
        require((sample < int(actual['loss_permille'])) == missing,
                f'{src} 方向 {reverse} 序号 {seq} 抽签与到达记录不符')
        naive_errors += (sample < int(nominal['loss_permille'])) != missing
        lost += missing
        if not missing:
            position += 1
    require(switch is None, '没有执行随机位置切换')
    return dict(seed=seed, mode=mode, datagrams=len(wire), lost=lost,
                nominal_time_disagreements=naive_errors, actual_time_disagreements=0)


def verify(root):
    rows = []
    for seed in SEEDS:
        for key, mode in enumerate(('now', 'prefix')):
            src = root / mode / f's{seed}'
            file = CONTROL / 'runs' / ('tail-report.csv' if key else 'envelope-144.csv')
            result = next(r for r in read(file) if int(r['seed']) == seed and r['name'] == 'ms-05719')
            require((src / 'phases.txt').read_text().split()[-1] == result['fingerprint'], '指纹不符')
            row = check_trace(src, seed, mode)
            require(int(result['net_lost']) == row['lost'] and result['net_queue_dropped'] == '0',
                    '丢包或排队丢弃不符')
            rows.append(row)
    for event in read(HERE / 'events.csv'):
        seed, stamp = int(event['seed']), int(event['boundary_us'])
        src = root / ('prefix' if event['plan'][0] == '1' else 'now') / f's{seed}'
        prior = [p for p in events(src) if p[0] < stamp]
        require(all(p[3] is None or p[3] < stamp for p in prior), '还有在途包')
        require(len(prior) == int(event['packets']) and sum(p[3] is None for p in prior) == int(event['losses']),
                '边界前报文总数或丢失数不符')
        if stamp == 21499785:
            variant = event['plan']
            replay = root / f'{seed}-{stamp}-{variant}-trace'
            rows.append(check_trace(replay, seed, variant,
                                    (stamp, int(event['count']), int(event['installed']))))
            if variant[0] == variant[1]:
                for path in src.glob('*.csv'):
                    require(path.read_bytes() == (replay / path.name).read_bytes(), str(path))
    return rows


def run(bin_dir, root):
    root.mkdir()
    for mode in ('now', 'prefix'):
        (root / mode).mkdir()
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(lambda r: run_case(bin_dir, root, r), read(HERE / 'events.csv')))


def run_case(bin_dir, root, point):
    seed = int(point['seed'])
    plan = point['plan']
    when = point['boundary_us']
    environment = dict(os.environ)
    environment.pop('AUDIT_TAIL_RULE', None)
    if plan[0] == '1':
        environment['AUDIT_TAIL_RULE'] = '1'
    environment['AUDIT_CURSOR'] = ','.join((when, point['count'], point['installed']))
    name = f'{seed}-{when}-{plan}'
    result = root / (name + '.csv')
    task = subprocess.run([bin_dir / 'batch', '--temporal', '--jobs', '1', '--out', result, WORLDS[seed]],
                          env=environment, check=True, capture_output=True, text=True)
    log = [line for line in task.stderr.splitlines() if line.startswith('exchange,')]
    require(log == ['exchange,' + ','.join(list(point.values())[1:])], name)
    ref = next(r for r in read(HERE / f'{when}-{plan}.csv') if int(r['seed']) == seed)
    trial, = read(result)
    require(all(k == 'wall_ms' or trial[k] == v for k, v in ref.items()), name)
    if when == '21499785':
        folder = root / (name + '-trace')
    elif plan[0] == plan[1]:
        folder = root / ('prefix' if plan[0] == '1' else 'now') / f's{seed}'
    else:
        return
    subprocess.run([bin_dir / 'trace', '--temporal', '--encode', '--departures', WORLDS[seed], folder],
                   env=environment, check=True, stdout=subprocess.DEVNULL)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('--bin-dir', type=Path)
    args = parser.parse_args()
    if args.bin_dir:
        run(args.bin_dir, args.folder)
    checked = verify(args.folder)
    with (args.folder / 'checks.csv').open('x', newline='') as file:
        writer = csv.DictWriter(file, fieldnames=list(checked[0]), lineterminator='\n')
        writer.writeheader()
        writer.writerows(checked)
