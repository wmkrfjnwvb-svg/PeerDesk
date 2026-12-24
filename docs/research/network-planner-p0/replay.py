"""Replay current desktop_metrics, preserving all evidence. No archived outcomes enter the runner.

python3 -B replay.py BIN OUT [--before OUT_BASE] [--suite smoke|focus] [--jobs 2]
--cases W18 motion-00668 ... overrides suite. Reuse completed cases in OUT only with the
same policy, binary and input digests. Exit 2 means a comparison or the W18 guard failed.
"""
import argparse, concurrent.futures, csv, hashlib, json, math, os, runpy, subprocess, sys
from pathlib import Path
from collections import defaultdict
sys.dont_write_bytecode = True
ARCHIVE = Path(__file__).resolve().parent
REPO = ARCHIVE.parents[2]
sys.path.insert(0, str(REPO/'scripts'))
from frame_quality import evaluate
verify = runpy.run_path(str(REPO/'scripts/check-office-w18.py'))['verify']
score = runpy.run_path(str(ARCHIVE/'scoring.py'))['score']

def read(p):
    with p.open(encoding='utf-8-sig', newline='') as f: return list(csv.DictReader(f))

def write(p, rows):
    if not rows: return
    with p.open('w', newline='') as f:
        w=csv.DictWriter(f, rows[0].keys()); w.writeheader(); w.writerows(rows)

def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def pct(a, n):
    return sorted(a)[math.ceil(len(a)*n/100)-1] if a else None

def cases(suite, selected=None):
    data={'W18': ('W18', REPO/'crates/e2e/bench/office-1223/W18.world')}
    for r in read(ARCHIVE/'pairs.csv'):
        if r['erase']: continue # deterministic erasures need a separately instrumented binary
        k=r['case']; path=ARCHIVE/'inputs'/(k+'.world')
        if sha(path)!=r['sha']: raise ValueError('world changed: '+k)
        data[k]=(r['group'], path)
    smoke=['W18','gap-00069-1-100-200','00069-0-scrolling','motion-00668','motion-01662',
           'mixed-switch-00853-85-typing','long-switch-04619-82-60']
    names=selected or dict(smoke=smoke,focus=list(data))[suite]
    return {k:data[k] for k in names}

def measure(folder):
    events=read(folder/'frames.csv')
    phases=read(folder/'phases.csv')
    q=score(folder, phases[0]['world_hash'])
    if folder.name=='W18':
        with (folder/'frames.csv').open() as f: q['w18_pass']=int(verify(phases,f))
    else: q['w18_pass']=None
    visible={int(x['at_us']):x for x in events if x['event']=='shown'}
    times=sorted(visible)
    q['max_gap_us']=max((b-a for a,b in zip(times,times[1:])),default=0)
    q['shown_p10_db']=pct([float(x['luma_psnr_db']) for x in visible.values()],10)
    q['shown_p50_db']=pct([float(x['luma_psnr_db']) for x in visible.values()],50)
    with (folder/'frames.csv').open() as f: rows,_,_=evaluate(csv.DictReader(f))
    waits=[x['wait_us'] for x in rows[1:]]
    q['first_action_us']=waits[0] if waits else None
    q['p50_us']=pct([x for x in waits if x is not None],50)
    q['frames_sha']=sha(folder/'frames.csv'); q['phases_sha']=sha(folder/'phases.csv')
    return q, rows, list(visible.values()), phases

def compare(group,k,b,a):
    old,src,v,p0=b; new,dst,w,p1=a
    if old['world_hash']!=new['world_hash'] or [(r['source'],r['start_us']) for r in src]!=[(r['source'],r['start_us']) for r in dst]:
        raise ValueError('different source: '+k)
    bad=[]
    def worse(x,y,smaller):
        return x is not None and (y is None or (y>x if smaller else y<x))
    for smaller,keys in [(True,'first_us first38_us first38_current_us after_clear_dips observed_dip_us same_source_dips pending freezes worst_wait_ms bad max_gap_us capture_p95_us capture_p99_us first_action_us p50_us p95_us p99_us max_us'),
                          (False,'first_db peak3_db motion_p10_db final_db final_current shown_p10_db shown_p50_db stops_pass visible')]:
        bad.extend(h for h in keys.split() if worse(old[h],new[h],smaller))
    for x,y in zip(p0,p1,strict=True):
        if int(y['freezes'])>int(x['freezes']):bad.append('phase_freezes')
        for h in ('shown_psnr_p10','end_psnr'):
            if x[h]!='NA' and (y[h]=='NA' or float(y[h])<float(x[h])):bad.append('phase_'+h)
    # Match visible copies by source and occurrence, independent of absolute arrival time.
    def by_source(events):
        r=defaultdict(list)
        for f in events:r[f['captured_source']].append(float(f['luma_psnr_db']))
        return r
    target=by_source(w); missing=lower=0
    for sid,vals in by_source(v).items():
        missing+=max(0,len(vals)-len(target[sid]))
        lower+=sum(y<x for x,y in zip(vals,target[sid]))
    if missing:bad.append('missing_view')
    if lower:bad.append('lower_view')
    deltas=[y['wait_us']-x['wait_us'] for x,y in zip(src[1:],dst[1:])
            if x['wait_us'] is not None and y['wait_us'] is not None]
    lost=sum(x['wait_us'] is not None and y['wait_us'] is None for x,y in zip(src[1:],dst[1:]))
    if lost:bad.append('lost')
    if any(d>0 for d in deltas):bad.append('later')
    if new['w18_pass']==0:bad.append('W18')
    row=dict(group=group,case=k,issues=' '.join(sorted(set(bad))),missing=missing,lower=lower,
             faster=sum(d<0 for d in deltas),later=sum(d>0 for d in deltas),lost=lost,
             worst_delta_us=max(deltas,default=None),same_frames=int(old['frames_sha']==new['frames_sha']))
    for h in ('changes','pending','first_action_us','p50_us','p95_us','p99_us','max_us','shown_p10_db','motion_p10_db','freezes','max_gap_us','sent_bytes'):
        row['b_'+h]=old[h];row['a_'+h]=new[h]
    return row

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('binary',type=Path); ap.add_argument('out',type=Path)
    ap.add_argument('--before',type=Path)
    ap.add_argument('--suite',choices=['smoke','focus'],default='smoke')
    ap.add_argument('--cases',nargs='+')
    ap.add_argument('--jobs',type=int,default=2)
    args=ap.parse_args()
    exe=args.binary.resolve(); binary_sha=sha(exe)
    out=args.out.resolve(); out.mkdir(exist_ok=True,parents=True)
    if args.before and out==args.before.resolve():ap.error('use separate directories')
    selected=cases(args.suite,args.cases)
    def run(k):
        group,path=selected[k]
        folder=out/k; folder.mkdir(exist_ok=True)
        mark=folder/'manifest.json'
        identity=dict(binary=binary_sha,input=sha(path),temporal=True,policy=os.environ.get('PEERDESK_SIM_PLANNER','off'))
        if not mark.exists():
            env=os.environ.copy();env.pop('TILE_DROP',None)
            with (folder/'phases.csv').open('x')as f,(folder/'run.log').open('x')as e:
                subprocess.run([exe,'--temporal','--frames',folder/'frames.csv',path],
                               check=True,stdout=f,stderr=e,env=env)
            if sha(exe)!=binary_sha: raise RuntimeError('binary replaced during replay')
            mark.write_text(json.dumps(dict(**identity,frames=sha(folder/'frames.csv'),phases=sha(folder/'phases.csv'))))
        if json.loads(mark.read_text())!=dict(**identity,frames=sha(folder/'frames.csv'),phases=sha(folder/'phases.csv')):
            raise RuntimeError('stale input, binary or results: '+k)
        result=measure(folder); q=result[0]; pair=None
        if args.before:
            prior=args.before/k
            meta=json.loads((prior/'manifest.json').read_text())
            if meta['input']!=identity['input'] or not meta['temporal'] or any(sha(prior/(h+'.csv'))!=meta[h] for h in ('frames','phases')):
                raise ValueError('baseline mismatch: '+k)
            pair=compare(group,k,measure(prior),result)
        print(k,'p95_us',q['p95_us'],'p10_db',q['shown_p10_db'],'freezes',q['freezes'],pair['issues'] if pair else '',flush=True)
        return dict(case=k,group=group,**q),pair
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool: results=list(pool.map(run,selected))
    rows=[r for r,_ in results]; pairs=[p for _,p in results if p]
    write(out/'results.csv',rows);write(out/'comparison.csv',pairs)
    bad=[p['case'] for p in pairs if p['issues']]
    print('cases',len(rows),'freezes',sum(r['freezes'] for r in rows),'failed',bad)
    if pairs:print('faster/later/lost',*[sum(p[key] for p in pairs) for key in ('faster','later','lost')])
    if bad or any(r['w18_pass']==0 for r in rows):raise SystemExit(2)

if __name__=='__main__':main()
