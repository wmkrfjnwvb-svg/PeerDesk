"""Deterministic open-loop tests from real frame and one-second series.

Only numeric summaries are produced. No network access. Fixed wire capacities,
service times and queue depths are deliberately hypotheses, never fitted labels.
"""
from collections import Counter
import argparse
import csv
import gzip
from itertools import groupby
from math import ceil
from pathlib import Path
from segments import run


def p95(values):
    a = sorted(x for x in values if x is not None)
    return round(a[ceil(.95 * len(a)) - 1], 3) if a else None


def recordings(path):
    with gzip.open(path, 'rt') as src:
        meta, events = None, []
        for line in src:
            tag, *v = line.strip().split(',')
            if tag == 'X':
                raise ValueError(f'cannot parse {v[0]}')
            if tag == 'M':
                if meta:
                    yield meta, events
                meta, events = v, []
            else:
                events.append((tag, tuple(map(int, v))))
        if meta:
            yield meta, events


PROFILES = {
    # Same bottleneck rate at different hops. The fast profile isolates peer pressure.
    'access': (25, 100, 12),
    'transit': (100, 25, 12),
    'slow_decode': (100, 100, 50),
}


def session(meta, events):
    code, role, fps, blocks, bad, tail = meta
    stats = Counter(k for k, _ in events)
    f = [v for k, v in events if k == 'F']
    view = [v for k, v in events if k == 'V']
    valid = (not any(map(int, (blocks, bad, tail))) and stats['G'] == 0
             and stats['E'] == 1)
    # Never treat control reports as if they came from the same recording clock as a host.
    out = dict(seed=code, role=role, configured_fps=fps, complete=int(valid),
               frames=len(f), no_output=stats['N'], views=len(view), feedback=stats['B'],
               measures=stats['P'], transport=stats['T'], retries=stats['R'],
               rtt95_ms=p95(v[1]/1000 for k,v in events if k=='B'),
               network_queue95_ms=p95(v[2]/1000 for k,v in events if k=='B'),
               encode95_ms=p95(v[7]/1000 for v in f if v[7]),
               decode95_ms=p95(v[3]/1000 for v in view if v[3]),
               receive95_ms=p95(v[5]/1000 for v in view if v[5]),
               quic_losses=sum(v[4] for k,v in events if k=='T'),
               congestion_events=sum(v[5] for k,v in events if k=='T'))
    if not valid:
        return out, []
    tests = []
    if f:
        if any(b[0] < a[0] or b[1] != a[1]+1 for a,b in zip(f,f[1:])) or any(v[3]<=0 for v in f):
            out['complete'] = 0
            return out, []
        for name,(first,second,decode) in PROFILES.items():
            frames = (dict(frame_id=i[1], submit_ms=i[0]/1000, size_bytes=i[3],
                           keyframe=i[2]==1, decode_ms=decode) for i in f)
            path = dict(access_mbps=first, backbone_mbps=second, access_delay_ms=2,
                        backbone_delay_ms=12, access_queue_ms=120, backbone_queue_ms=120)
            result = run(frames, path)
            counts = Counter(x['status'] for x in result)
            assert len(f)==sum(counts.values())
            tests.append(dict(seed=code, profile=name, total=len(f),
                decoded=counts['decoded'], access_drop=counts['drop_access'],
                transit_drop=counts['drop_backbone'], wait_key=counts['wait_keyframe'],
                access_wait95=p95(x['access_wait_ms'] for x in result),
                transit_wait95=p95(x['backbone_wait_ms'] for x in result),
                decoder_wait95=p95(x['receiver_wait_ms'] for x in result),
                completion95=p95(x['latency_ms'] for x in result)))
    if view:
        # Preserve observed service sequence, vary offered cadence. A saturated
        # single decoder is a stress test, not an inferred historical queue.
        for hz in (25,30,60):
            ready=0
            waits=[]
            for i,v in enumerate(view):
                if not v[3]:
                    continue
                t=i*1000/hz
                waits.append(max(0,ready-t))
                ready=max(t,ready)+v[3]/1000
            tests.append(dict(seed=code,profile=f'decode_{hz}',total=len(view),
                              measured=len(waits),decoder_wait95=p95(waits),
                              over100=sum(w>100 for w in waits)))
    return out, tests


def seconds(path):
    # Fluid queue at one-second resolution. No packet/gesture claims from these data.
    with gzip.open(path,'rt') as f:
        for key,items in groupby(csv.DictReader(f),lambda r:r['series']):
            samples=list(items)
            for rate in (8,25):
                queue_ms=0
                end=None
                waits=[]
                breaks=0
                for s in samples:
                    t=int(s['elapsed_ms'])
                    if end is not None and t<=end:
                        raise ValueError('unordered samples')
                    if end is None or t-end>2000:
                        queue_ms=0
                        breaks+=1
                        dt=1000
                    else:
                        dt=t-end
                    end=t
                    demand=int(s['wire_kbps'] or s['video_kbps'])
                    queue_ms=max(0,queue_ms+dt*(demand/(rate*1000)-1))
                    waits.append(queue_ms)
                yield dict(series=key, side=samples[0]['side'], samples=len(samples), runs=breaks,
                    assumed_mbps=rate, excess95_ms=p95(waits), peak_ms=round(max(waits),3),
                    exceeds=sum(x>0 for x in waits))


def table(dest, data):
    with dest.open('w',newline='') as out:
        writer=csv.DictWriter(out,list(dict.fromkeys(k for x in data for k in x)),lineterminator='\n')
        writer.writeheader()
        writer.writerows(data)


def main():
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument('root',type=Path)
    root=cli.parse_args().root
    source, tests = [], []
    for meta,events in recordings(root/'events.csv.gz'):
        sample,results=session(meta, events)
        source.append(sample)
        tests.extend(results)
    table(root/'sessions.csv',source)
    table(root/'paths.csv',tests)
    samples=list(seconds(root/'series.csv.gz'))
    table(root/'seconds.csv',samples)
    table(root/'isolated.csv',list(seconds(root/'mixed.csv.gz')))
    print('recordings',len(source),'profile runs',len(tests),'series runs',len(samples))
    print('roles',Counter(r['role'] for r in source),'invalid',sum(not s['complete'] for s in source))
    print('frames',sum(r['frames'] for r in source),'view events',sum(r['views'] for r in source))


if __name__=='__main__':
    main()
