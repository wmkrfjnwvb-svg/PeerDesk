"""Supplementary controlled-loss experiment, independent of the production roster."""
import csv, hashlib, json, os, subprocess, sys
from itertools import groupby
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
from action_chain import evidence,scanout,parse,read,check

def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def make_world(data,at=None):
    head=data.replace('max_bps 30000000','max_bps 1800000').split('\nphases ')[0]
    trace='''phases 3
phase.0 action=idle frames=30
phase.1 action=scrolling frames=90
phase.2 action=idle frames=30
'''
    link='link.{} at={} delay_us=47000 jitter_us=0 fifo_jitter=0 batch_us=0 loss_permille={} rate_bps=- max_queue_us=200000 up=1 spikes=- doze=- busy=-'
    plan=[(0,0)]
    if at is not None:plan.extend([at,(at[0]+1,0)])
    return head+'\n'+trace+'links '+str(len(plan))+'\n'+'\n'.join(link.format(i,t,loss) for i,(t,loss) in enumerate(plan))+'\n'

def attempt(root,name,program,data,at=None):
    world=root/(name+'.world')
    folder=root/name
    if program is not None:
        check(not world.exists() and not folder.exists(),'preserve earlier run')
        world.write_text(make_world(data,at))
        cmd=[str(program),'--world',str(world),'--out',str(folder),'--mode','marker','--route','direct','--fps','30']
        with (root/(name+'.log')).open('xb') as out:
            p=subprocess.run(cmd,stdout=out,stderr=subprocess.STDOUT)
        check(p.returncode==0,f'runner exit {p.returncode} in {name}')
    check(world.read_text()==make_world(data,at),'world differs from plan')
    return folder

def timeline(folder,targets):
    log=list(read(folder/'rtc.tsv'))
    origin,=[int(x['world_us']) for x in log if x['event']=='trace_start']
    ids={(parse(x['value'])['dd_offer_id'],parse(x['value'])['dd_answer_id'],x['host']) for x in log if x['event']=='stats' and 'dd_offer_id=' in x['value']}
    check(len(ids)==2 and all(a==b and int(a)>0 for a,b,h in ids) and len({a for a,_,_ in ids})==1,'missing DD observation')
    tx=[]
    wire=[]
    for x in read(folder/'wire.tsv'):
        e=parse(x['value'])
        e['t']=int(x['world_us'])-origin
        e['host']=x['host']
        wire.append(e)
        if e['sim_wire']=='tx' and e['pt']=='96' and int(e['payload'])>0:
            check(e.get('dd')=='ok' and (e['dd_first']=='0' or int(e['dd_targets'])==targets),'media missing negotiated dependency')
            tx.append(e)
    check(tx and tx[0]['dd_structure']=='1','missing initial structure')
    frames=[list(members) for _,members in groupby(tx,key=lambda e:e['rtp'])]
    check(len(frames)==len({x['rtp'] for x in tx}),'ambiguous interleaving')
    for f in frames:
        check(f[0]['dd_first']=='1' and f[-1]['dd_last']=='1' and len({x['dd_frame'] for x in f})==1,'partial transmitted frame')
    dgrams=[dict(r,t=int(r['send_us'])-origin) for r in read(folder/'datagrams.tsv') if r['measured']=='1']
    return origin,log,wire,frames,dgrams

def draw(index):
    # World layout 1 in core::sim::Rng. Each successful packet consumes
    # one draw for loss and one for jitter. A loss skips the jitter draw.
    mask=(1<<64)-1
    x=(1+(index+1)*0x9e3779b97f4a7c15)&mask
    x=((x^(x>>30))*0xbf58476d1ce4e5b9)&mask
    x=((x^(x>>27))*0x94d049bb133111eb)&mask
    return (x^(x>>31))%1000

def select(f,dgrams):
    for t in dict.fromkeys(x['t'] for x in f):
        candidates=[(i,r) for i,r in enumerate(dgrams) if r['t']==t]
        for i,r in candidates:
            if (r['kind'],r['route'])!=('media','0'):continue
            value=draw(2*i)+1
            if any(row['route']=='0' and draw(2*j-int(j>i))<value for j,row in candidates if j!=i):continue
            return (t,value)
    return None

def choose(frames,dgrams,targets):
    for i in range(2,len(frames)-2):
        f=frames[i:i+3]
        if any(not 1500000<=x[0]['t']<3500000 for x in f):continue
        a,b,c=(x[0] for x in f)
        if [e['dd_tid'] for e in (a,b,c)]!=['0',str(targets-1),'0']:continue
        if [e['dd_diffs'] for e in (a,b,c)]!=[str(targets),'1',str(targets)]:continue
        if any(int(y['dd_frame'])!=int(x['dd_frame'])+1 for x,y in [(a,b),(b,c)]):continue
        if all(select(frame,dgrams) for frame in f[:2]):return i
    raise ValueError('no isolated loss opportunity')

def prove(folder,targets,plan,loss_index,expected):
    origin,log,wire,frames,dgrams=timeline(folder,targets)
    planned=plan[0]
    seen={(x.get('ssrc'),x.get('seq')) for x in wire if x['sim_wire']=='rx' and x['t']<=planned+49000}
    missing=[x for x in frames[loss_index] if x['t']==planned and (x['ssrc'],x['seq']) not in seen]
    check(len(missing)==1,'expected exactly one absent media packet in the chosen frame')
    missed=missing[0]
    check(missed['t']==planned and frames[loss_index][0]['dd_tid']==expected,'loss did not hit planned layer')
    lost=[(r['t'],r['route'],r['kind']) for r in dgrams if r['result']=='drop']
    check(lost==[(planned,'0','media')],'extra or missing loss')
    check(not any(r['result']=='drop' and r['kind']!='media' for r in dgrams),'also lost control')
    # The receiver also logs the restored primary packet at RTX receipt.
    check(not any(x['sim_wire']=='rx' and x['pt']=='35' for x in wire),'received repair confound')
    nxt=frames[loss_index+1][0]
    check(int(nxt['dd_frame'])==int(missed['dd_frame'])+1,'missing following frame')
    check(nxt['dd_diffs']==('2' if expected=='1' else '1') and nxt['dd_tid']==str(targets-1-int(expected)),'unexpected reference graph')
    nacks=[x['t'] for x in wire if x['sim_wire']=='nack_tx' and x['ssrc']==missed['ssrc'] and missed['seq'] in x['ids'].split(',')]
    rtx=[x['t'] for x in wire if x['sim_wire']=='rx' and x['pt']=='97' and x['osn']==missed['seq'] and x['rtp']==missed['rtp']]
    rx_original=[x['t'] for x in wire if x['sim_wire']=='rx' and (x['ssrc'],x['seq'])==(missed['ssrc'],missed['seq'])]
    check(all(t in rtx for t in rx_original),'primary packet without RTX')
    check(nacks,'missing independent NACK evidence')
    dec=[(int(r['world_us'])-origin,int(parse(r['value'])['frame'])) for r in log if r['event']=='decoded' and parse(r['value'])['rtp']==nxt['rtp']]
    decode=[int(r['world_us'])-origin for r in read(folder/'playout.tsv') if r['event']=='decode' and parse(r['value'])['sim_playout']==nxt['rtp'] and parse(r['value'])['decode_status']=='0']
    receipt=[]
    next_at=None
    if dec:
        (next_at,frame),=dec
        check(decode and min(decode)<=next_at,'missing decode result')
        src,_,_,_,accepted,decoded,_=evidence(folder)
        check(accepted[frame]['class']!='Key','unexpected reset')
        for phase in range(16):
            picked,visible,_,_=scanout(folder/f'phase-{phase:02}',phase,src,accepted,decoded)
            if frame in visible.values() and frame in picked and picked[frame]['scene']:
                receipt.append(int(picked[frame]['at_us']))
    return dict(dropped_tid=expected,drop_at_us=planned,dropped_seq=missed['seq'],next_tid=nxt['dd_tid'],next_diff=nxt['dd_diffs'],next_tx_us=nxt['t'],
                nack_us=min(nacks,default=None),rtx_rx_us=min(rtx,default=None),next_decode_us=next_at,
                next_decode_before_rtx=bool(next_at and next_at<min(rtx)) if rtx else None,visible_phases=len(receipt),
                first_visible_us=min(receipt,default=None),before_rtx_phases=sum(t<min(rtx) for t in receipt) if rtx else None)

def main():
    root=Path(sys.argv[1]).resolve()
    layers=int(sys.argv[2])
    assert layers in (1,2)
    program=Path(sys.argv[3]).resolve() if len(sys.argv)>3 else None
    if program:
        root.mkdir()
        src=Path(sys.argv[4]).resolve()
        (root/'seed.world').write_bytes(src.read_bytes())
        meta=dict(binary=sha(program),library=sha(Path(os.environ['LD_LIBRARY_PATH'])/'libpeerdesk_rtc.so'),targets=layers,source=sha(src))
        (root/'meta.json').write_text(json.dumps(meta,sort_keys=True,indent=2)+'\n')
    data=(root/'seed.world').read_text()
    clean=attempt(root,'clean',program,data)
    *_,frames,dgrams=timeline(clean,layers)
    check(all(x['result']!='drop' for x in dgrams),'loss in clean run')
    i=choose(frames,dgrams,layers)
    results=[]
    for k,j in [('middle',i+1),('base',i)]:
        x=frames[j][0]
        plan=select(frames[j],dgrams)
        folder=attempt(root,k,program,data,plan)
        results.append(prove(folder,layers,plan,j,x['dd_tid']))
    out=json.dumps(results,indent=2,sort_keys=True)+'\n'
    print(out)
    if program:(root/'result.json').write_text(out)
    else:check(out==(root/'result.json').read_text(),'unmatched reconstruction')
if __name__=='__main__':main()
