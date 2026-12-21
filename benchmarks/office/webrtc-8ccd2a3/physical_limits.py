"""Static scan of sealed tasks for zero service on a required unchanging segment.
Never creates a score, a run receipt, or an exemption from the campaign.
"""
from pathlib import Path
from collections import Counter,defaultdict
import csv,sys,json,re,hashlib
root=Path(sys.argv[1])
target=Path(sys.argv[2])
def digest(data):return hashlib.sha256(data).hexdigest()
def need(ok,msg):
    if not ok:raise ValueError(msg)
manifest=json.loads((root/'manifest.json').read_text())
need(digest((root/'manifest.json').read_bytes())==json.loads((root/'seal.json').read_text())['sha256'],'bad seal')
need(manifest['revision']=='8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8','unexpected candidate')
need(digest((root/'cases.json').read_bytes())==manifest['inputs']['cases.json'],'case digest')
tasks={}
for row in json.loads((root/'cases.json').read_text()):
    if row['shared']: continue
    for mode in ['replay','marker','text']:
        for route in ['direct','relay']:
            task=dict(world=row['sha256'],mode=mode,route=route,seed=row['seed'],
                      source_fps=row['fps'],fps=min(row['fps'],60),ipv6='v6' in row['name'].lower())
            key=digest(json.dumps(task,sort_keys=True,ensure_ascii=False,separators=(',',':')).encode())
            tasks.setdefault(key,(row,task))
need(len(tasks)==48186,'task count')
windows={}
def scan(task):
    identity=task['world'],task['fps']
    if identity in windows:return windows[identity]
    raw=(root/'worlds'/(identity[0]+'.world')).read_bytes()
    need(digest(raw)==identity[0],'world changed')
    w=dict(line.split(' ',1) for line in raw.decode().splitlines() if line and not line.startswith('#'))
    src,fps=int(w['fps']),task['fps']
    frames=sum((int(dict(p.split('=',1) for p in w[f'phase.{i}'].split())['frames'])*fps+src-1)//src
               for i in range(int(w['phases'])))
    end=frames*1_000_000//fps+2_000_000
    windows[identity]=[]
    if w.get('seg_steps')!='0' or w.get('seg_routes')!='0':return []
    for direction in ['fwd','rev']:
        field='seg.b-egress.'+direction
        if field not in w:continue
        cap=next(x.removeprefix('capacity=') for x in w[field].split() if x.startswith('capacity='))
        if not cap.startswith('trace:repeat:'):continue
        rows=[tuple(map(int,item.split('@'))) for item in cap.split(':',2)[2].split(',')]
        need(all(dt>0 and rate>=0 for dt,rate in rows),'bad trace')
        if not any(rate==0 for dt,rate in rows): continue
        t=0
        gaps=[]
        while t<end:
            for dt,rate in rows:
                if t>=end:break
                if rate==0:
                    if gaps and gaps[-1][1]==t:gaps[-1][1]=t+dt
                    else:gaps.append([t,t+dt])
                t+=dt
        for a,b in gaps:
            # Durations clipped to the actual measured run plus two-second drain.
            windows[identity].append(dict(segment=field,window_us=end,start_us=a,until_us=min(b,end),
                                         duration_us=min(b,end)-a,entire_run=int(a==0 and b>=end)))
    return windows[identity]
records=[]
for key,(origin,t) in sorted(tasks.items()):
    for gap in scan(t):
        records.append(dict(key=key,family=origin['family'],name=origin['name'],mode=t['mode'],
                            route=t['route'],world=t['world'],**gap))
with target.open('w') as out:
    writer=csv.DictWriter(out,fieldnames=list(records[0]),delimiter='\t',lineterminator='\n')
    writer.writeheader()
    writer.writerows(records)
for test in [lambda x:True,lambda x:x['duration_us']>=3_000_000,lambda x:x['duration_us']>=10_000_000,lambda x:x['entire_run']]:
    print(Counter((family,seg) for family,seg,key in {(x['family'],x['segment'],x['key']) for x in records if test(x)}))
print('total',len(tasks),'unique worlds and rates',len(windows),'gaps',len(records))
