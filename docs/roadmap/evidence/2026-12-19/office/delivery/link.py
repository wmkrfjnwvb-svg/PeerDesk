"""Separate nominal RTT, rate and forward jitter on a lossless synthetic path."""
import argparse
from collections import Counter
from itertools import product
from pathlib import Path
from statistics import fmean

from review import details, emit, latency, motion, pressure, segments
from worlds import ORDERS, SERVICE, world


def retries(folder):
    # Only simulator timestamps are comparable across the endpoints.
    # Never infer what the sender knew from the simulator's receive clock.
    arrival = {r['seq']: int(r['arrived_us']) for r in motion.read(folder / 'arrivals.csv')}
    originals = {}
    counts = Counter()
    for packet in motion.read(folder / 'pacing.csv'):
        key = packet['frame'], packet['fragment']
        if packet['kind'] == 'original':
            if key in originals:
                raise ValueError('duplicate original')
            originals[key] = arrival[packet['seq']]
        elif packet['kind'] == 'rtx':
            arrived = originals[key]
            counts['rtx'] += 1
            counts['already_arrived'] += int(arrived <= int(packet['at_us']))
            counts['original_no_later'] += int(arrived <= arrival[packet['seq']])
    return counts


def measure(name, folder):
    p = list(pressure(motion, name, 'candidate', folder))
    d = list(details(name, 'candidate', folder, motion))
    m = list(segments(name, 'candidate', folder, folder))
    l = latency(name, 'candidate', folder)
    if not (len(m) == len(d) == len(p) == 6 and l['sources'] == 720 and l['missing'] == 0):
        raise ValueError(name + ': incomplete group')
    return dict(ge25=sum(r['visible_ge25'] for r in m), timely=sum(r['timely_ge25'] for r in m),
                band=sum(r['visible_in_band'] for r in m), fps=fmean(r['visible_mean_fps'] for r in m),
                wait_flight=sum(r['in_flight'] for r in p), cadence=sum(r['cadence'] for r in p),
                wait_pacer=sum(r['pacer'] for r in p), wire_mbps=fmean(r['switch_wire_mbps'] for r in d),
                switch_retry_kb=sum(r['change_retry_kb'] for r in d),
                **{k: v for k, v in l.items() if k.endswith('ms')})


def sweep(archive, extra):
    identity = None
    for rate, delay, jitter in product((100, 25), (3200, 18000), (800, 3000)):
        key = rate, delay, jitter
        name = f'r{rate}d{delay}j{jitter}'
        anchor = {(100, 3200, 800): 'hd', (25, 18000, 3000): 'cross'}.get(key)
        inputs = archive/'sweep39'/anchor if anchor else extra/name
        folder = archive/('q40-' + anchor) if anchor else extra/(name + '-q40')
        log = (folder / 'run.log').read_text(encoding='utf-8')
        scenes = sorted(line for line in log.splitlines() if line.startswith('scene='))
        if len(scenes) != 6 or '0 个失败' not in log:
            raise ValueError(name + ': missing scenes')
        index = {m['name']: (path, m) for path, m in motion.index(folder).values()}
        times, count = [], Counter()
        for i, order in enumerate(ORDERS, 1):
            case = f'bl1-{i}'
            actual = (inputs / (case + '.world')).read_text(encoding='utf-8')
            if actual != world(case, 97, order, SERVICE, (*key, 0)):
                raise ValueError(name + ': unexpected configuration')
            path, meta = index[case]
            if int(meta['seed']) != 97 or int(meta['net_lost']) or int(meta['net_queue_dropped']):
                raise ValueError(name + ': unexpected seed or loss')
            times.append(motion.trace(path)[:2])
            counts = retries(path)
            counts['scheduled'] = int(meta['retransmitted'])
            if counts['rtx'] > counts['scheduled']:
                raise ValueError(name + ': retry counts disagree')
            count.update(counts)
        if identity is None:
            identity = scenes, times
        if identity != (scenes, times):
            raise ValueError(name + ': different motion or change times')
        yield dict(rate_mbps=rate, base_rtt_ms=delay*2/1000, jitter_ms=jitter/1000,
                   **measure(name, folder), scheduled=count['scheduled'],
                   rtx=count['rtx'], already_arrived=count['already_arrived'],
                   original_no_later=count['original_no_later'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('extra', type=Path)
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    emit(args.out, list(sweep(args.archive, args.extra)))
