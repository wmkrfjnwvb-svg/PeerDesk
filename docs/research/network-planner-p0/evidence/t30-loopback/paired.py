"""按输入序号对齐阶段、显示间隔、超时与路径变化。输入、取图、网络、线程调度均保留全额。"""
import csv
import gzip
import sys
from pathlib import Path

STAGES='up app pickup read plan encode_queue encode return_to_host packetize pace transport assemble decode_queue decode handoff deliver'.split()
COLUMNS='op frame seq offset total psnr payload_hash'.split()
CPU='read_cpu encode_cpu decode_cpu read_forced encode_forced decode_forced read_minor encode_minor decode_minor watch_gap relay_late'.split()

def read(path):
    with (gzip.open(path,'rt') if path.suffix=='.gz' else path.open()) as f:
        yield from csv.DictReader(f)

def pair(rows):
    groups=[[r for r in rows if r['run']==name] for name in ('a1','c1')]
    for group in groups:
        if [int(r['op']) for r in group]!=list(range(1,73)):
            raise ValueError('需要完整的单对 a1 c1')
        last=None
        for r in group:
            for k in STAGES+CPU+'frame seq offset total'.split():
                r[k]=int(r[k])
            if r['total']-sum(r[k] for k in STAGES) not in range(4):
                raise ValueError('时钟不守恒')
            r['gap']=r['offset']+r['total']-last if last else 0
            last=r['offset']+r['total']
    for a,c in zip(*groups):
        result=dict(op=a['op'],late=c['total']>a['total'],new_timeout=a['total']<=60000<c['total'],
            payload_changed=a['payload_hash']!=c['payload_hash'],quality_lower=float(c['psnr'])<float(a['psnr']))
        for name,row in zip(('a','c'),(a,c)):
            for k in ['gap',*COLUMNS[1:],*STAGES,*CPU,'rgb','tile','miss']:
                result[f'{name}_{k}']=row.get(k,'')
        for k in ['gap','offset','total',*STAGES]:
            result[f'd_{k}']=c[k]-a[k]
        yield result

if __name__=='__main__':
    rows=list(pair(list(read(Path(sys.argv[1])))))
    with Path(sys.argv[2]).open('x') as f:
        w=csv.DictWriter(f,rows[0].keys(),lineterminator='\n')
        w.writeheader()
        w.writerows(rows)
    for k in ['late','new_timeout','quality_lower','payload_changed']:
        print(k,[r['op'] for r in rows if r[k]])
    for k in ['c_total','d_total','c_gap','d_gap']:
        r=max(rows,key=lambda x:x[k])
        print(k,r[k],'op',r['op'],'A→C',r['a_total'],r['c_total'],'Δus',*[f'{s}={r["d_"+s]}' for s in STAGES])
