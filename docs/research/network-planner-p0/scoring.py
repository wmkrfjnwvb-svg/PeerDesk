"""Supplement the office score with capture, traffic and freeze metrics."""
import csv, math, runpy
from pathlib import Path

analyze = runpy.run_path(str(Path(__file__).with_name("office_score.py")))["analyze"]

def read(p):
    with p.open(encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))

def quantile(a,f):
 a=sorted(x for x in a if x is not None);return a[math.ceil(f*len(a))-1]if a else None
def hit(v,t):return int(v!=None and v<=t)
def score(folder,k):
 ph=read(folder/'phases.csv');events=read(folder/'frames.csv')
 assert len(ph)==int(ph[0]['phase_count']) and {p['world_hash'] for p in ph}=={k}
 (q,stops),=analyze(folder/'frames.csv',{k:ph})
 assert q['world_hash']==k
 times=[int(x['at_us']) for x in events if x['event']=='source']
 shown={int(v['at_us']):v for v in events if v['event']=='shown'}
 visible=[v for t,v in sorted(shown.items())]
 dur=int(events[-1]['at_us'])
 delays=[int(x['at_us'])-int(x['captured_us']) for x in visible]
 best=[float(x['luma_psnr_db']) for x in visible if int(x['at_us'])<=3000000]
 assert dur==sum(int(x['duration_us'])for x in ph)
 t=q['first38_us'];cur=q['first38_current_us']
 counts=[int(p['freezes']) for p in ph]
 assert all(n>=0 for n in counts)
 q.update(first38_1s=hit(t,1000000),first38_1500=hit(t,1500000),first38_3s=hit(t,3000000),current38_3s=hit(cur,3000000),final38=int((q['final_db']or 0)>=38),final38_current=int(q['final_current']and(q['final_db']or 0)>=38),peak3_db=max(best,default=None),duration_us=dur,visible=len(visible),capture_p50_us=quantile(delays,.5),capture_p95_us=quantile(delays,.95),capture_p99_us=quantile(delays,.99),freezes=sum(counts),worst_wait_ms=max((float(x['max_wait_ms'])for x in ph if x['max_wait_ms']!='NA'),default=None),bad=max(int(x['session_bad'])for x in ph),sent_bytes=sum(int(x['sent_datagram_bytes']) for x in ph))
 return q
