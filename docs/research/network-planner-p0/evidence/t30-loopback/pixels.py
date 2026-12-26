"""同程序、协商 B、仅切换 RGB 内联。追踪一对和无追踪 BA AB BA 分开存放。"""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

HERE=Path(__file__).resolve().parent
RESEARCH=Path(os.getenv('PEERDESK_ROOT',HERE/'src'))/'docs/research/network-planner-p0'
sys.path.insert(0,str(RESEARCH))
from measure_input import rank
import input_stages

def metrics(rows):
    values=[int(r['total']) for r in rows]
    quality=[float(r['psnr']) for r in rows]
    shown=[int(r['offset'])+int(r['total']) for r in rows]
    gaps=[b-a for a,b in zip(shown,shown[1:])]
    if min(gaps)<-1 or not all(math.isfinite(q) and 0<=q<=99 for q in quality):
        raise ValueError('显示倒序或无效画质')
    return dict(p50=rank(values,.5),p95=rank(values,.95),peak=max(values),
                over60=sum(t>60000 for t in values),p10=rank(quality,.1),gap=max(gaps),
                gap_op=gaps.index(max(gaps))+2,over200=sum(g>200000 for g in gaps))

def parse(log):
    def one(pattern):
        result=re.findall(pattern,log,re.M)
        if len(result)!=1:
            raise ValueError(f'需要唯一记录 {pattern}')
        return result[0]
    one(r'^test result: ok\. 1 passed;')
    if set(re.findall(r'ab_group=(\w+) host_ack=(\d+)',log))!={('B','1')}:
        raise ValueError('未确认 B')
    rtt,delivered,size=map(int,one(r'^rtt_us=(\d+) delivered=(\d+) expired=0 bad=0 bytes=(\d+)$'))
    peak=int(one(r'^fixture_reordered=0 max_first_response_gap_us=(\d+)$'))
    rows=[]
    for line in re.findall('^sample=(.*)$',log,re.M):
        fields=line.split(',')
        op,offset,up,app,pickup,post,total=map(int,fields[:-1])
        if (op!=len(rows)+1 or min(offset,up,app,pickup,post)<0
            or total-up-app-pickup-post not in range(4)
            or (offset<rows[-1]['offset'] if rows else offset!=0)):
            raise ValueError(f'时序异常 {line}')
        rows.append(dict(op=op,offset=offset,up=up,app=app,pickup=pickup,post=post,total=total,psnr=float(fields[-1])))
    if len(rows)!=72 or re.search(r'^(order_change|missing)=',log,re.M):
        raise ValueError('缺图或倒序')
    result=metrics(rows)
    if abs(peak-result['gap'])>2:
        raise ValueError('首图间隔与原始时钟不符')
    result.update(rows=rows,rtt=rtt,delivered=delivered,size=size,gap=peak)
    return result

def check(a,c):
    flags={
        'rtt':any(not 35000<=t['rtt']<=45000 for t in (a,c)),
        'delivery':c['delivered']<a['delivered'],
        'quality':c['p10']<43 or any(y['psnr']<x['psnr'] for x,y in zip(a['rows'],c['rows'])),
        'p95':c['p95']>60000 or c['p95']>=a['p95'],
        'late':c['over60']>a['over60'],
        'gap':c['gap']>a['gap'] or c['over200']>a['over200']}
    return [name for name,failed in flags.items() if failed]

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def run(exe,out,order):
    out.mkdir(exist_ok=False)
    env={k:v for k,v in os.environ.items() if not k.startswith('PEERDESK_')}
    common=dict(PEERDESK_TEST_RECYCLE='1',PEERDESK_INLINE_TILE='1',PEERDESK_FOREGROUND='0',PEERDESK_LOSSLESS_INPUT='1')
    cmd=[str(exe),'--ignored','--exact','--nocapture','callback_b_rtt40']
    meta=dict(cmd=cmd,sha256=digest(exe),shared=common,order=order,PEERDESK_INLINE_RGB={'a':'0','c':'1'})
    (out/'setup.json').write_text(json.dumps(meta,indent=2))
    for tag in order:
        if digest(exe)!=meta['sha256']:
            raise ValueError('程序已变化')
        with (out/f'{tag}.log').open('x') as fp:
            task=subprocess.run(cmd,stdout=fp,stderr=subprocess.STDOUT,
                env=dict(env,**common,PEERDESK_INLINE_RGB=meta['PEERDESK_INLINE_RGB'][tag[0]]),timeout=60)
        if task.returncode:
            raise RuntimeError(f'{tag} 执行失败，保留原始日志')
        parse((out/f'{tag}.log').read_text())

def marks(log):
    frames={}
    for label,frame,bit in re.findall(r'^point=\d+,(encode_start|decode_start|inline_miss),(\d+),(\d+),',log,re.M):
        row=frames.setdefault(int(frame),dict(miss=0))
        if label=='inline_miss':
            if row.pop('rgb',None)!=1 or row['miss']:
                raise ValueError('试编失败时序异常')
            row['miss']=1
            continue
        key='rgb' if label=='encode_start' else 'tile'
        if key in row or bit not in ('0','1') or (key=='rgb' and bit=='1' and row['miss']):
            raise ValueError('重复或无效的路径标记')
        row[key]=int(bit)
    return frames

def summarize(out,order,trace):
    runs={}
    data=[]
    flags=[]
    for tag in order:
        path=out/f'{tag}.log'
        log=path.read_text()
        if trace!=('point=' in log):
            raise ValueError('诊断类型不符')
        report=parse(log)
        rows=list(input_stages.read(path)) if trace else [dict(run=tag,**r) for r in report['rows']]
        if trace:
            if any(x[k]>=y[k] for k in ('frame','seq') for x,y in zip(rows,rows[1:])):
                raise ValueError('帧或序号倒序')
            modes=marks(log)
            for row in rows:
                row.update(modes[row['frame']])
            counts={k:sum(r[k] for r in rows) for k in ('rgb','tile','miss')}
            print(tag,'branches',counts)
            if bool(counts['rgb'])!=(tag[0]=='c') or not counts['tile']:
                flags.append(tag+'_path')
                print(tag,'未命中指定路径')
            input_stages.summary(rows)
            for k in ('watch_gap','relay_late','read_forced','encode_forced','decode_forced'):
                print(tag,k,'peak',max(r[k] for r in rows))
        data.extend(rows)
        runs[tag]=report
        print(tag,{k:v for k,v in report.items() if k!='rows'})
    for n in range(1,len(order)//2+1):
        a,c=runs[f'a{n}'],runs[f'c{n}']
        failures=check(a,c)
        if trace:
            left,right=([r['payload_hash'] for r in data if r['run']==t] for t in (f'a{n}',f'c{n}'))
            if left!=right:
                failures.append('payload')
        print(n,'later',sum(y['total']>x['total'] for x,y in zip(a['rows'],c['rows'])),'recheck',failures)
        flags.extend(failures)
    with (out/'pixels.csv').open('w') as fp:
        writer=csv.DictWriter(fp,list(dict.fromkeys(k for row in data for k in row)),lineterminator='\n')
        writer.writeheader()
        writer.writerows(data)
    return 2 if flags else 0

def order_for(mode):
    return {'trace':['a1','c1'],'reverse':['c1','a1'],
            'untraced':'c1 a1 a2 c2 c3 a3'.split()}[mode]

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('out',type=Path)
    p.add_argument('--exe',type=Path)
    mode=p.add_mutually_exclusive_group()
    mode.add_argument('--untraced',action='store_true')
    mode.add_argument('--reverse',action='store_true')
    args=p.parse_args()
    order=order_for('untraced' if args.untraced else 'reverse' if args.reverse else 'trace')
    if args.exe:
        run(args.exe.resolve(),args.out,order)
    sys.exit(summarize(args.out,order,not args.untraced))
