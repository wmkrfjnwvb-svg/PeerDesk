"""Match FEC packets by SSRC and sequence, and find first measured transport differences."""
from itertools import zip_longest
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
from feedback_bits import q,t
ARMS={"F1":f.ARMS["F1"],"P":("earlyfec-24","6d59e34ba64a8fa1454fc32e30b1031a64ceba2e"),
      "H":("native-24","ed087b3bdeae38a82f3c64bf9027138850cc4ed8")}
def rel(folder):
    return next(int(r['world_us']) for r in q.read(folder/'rtc.tsv') if r['event']=='trace_start')
def first(r):
    return min(r,default='NA')
def repair(folder):
    start=rel(folder)
    tx,rx={},{}
    nacks=[]
    for r in q.read(folder/'wire.tsv'):
        v=q.parse(r['value'])
        at=int(r['world_us'])-start
        if v.get('pt')!='35' or v['sim_wire'] not in ('tx','rx') or at<0:continue
        k=v['ssrc'],v['seq']
        if v['sim_wire']=='tx':
            q.check(r['host']=='true' and k not in tx,'reused FEC sequence')
            tx[k]=at
        else:
            q.check(r['host']=='false' and k in tx and at>=tx[k],'orphaned repair')
            rx.setdefault(k,at)
    latest={}
    for r in q.read(folder/'rtc.tsv'):
        if r['event']!='stats' or r['host']!='true' or int(r['world_us'])<start:continue
        v=q.parse(r['value'])
        latest.update(v)
        if int(v.get('nacks_rx',0)):nacks.append(int(r['world_us'])-start)
    fields=('repair_pre_rtt','repair_pre_missing','repair_first_on','repair_on','nacks_rx','pli_rx','rtx_sent','total_send_delay_us')
    return dict(**{k:latest.get(k,'NA') for k in fields},
                first_nack_sample_us=first(nacks),first_repair_tx_us=first(tx.values()),first_repair_rx_us=first(rx.values()),
                repair_tx=len(tx),repair_rx=len(rx),repair_tx_before_1s=sum(v<1000000 for v in tx.values()),
                repair_rx_before_1s=sum(v<1000000 for v in rx.values()))
def track(folder):
    start=rel(folder)
    rows=[]
    for r in q.read(folder/'datagrams.tsv'):
        if r['measured']!='1':continue
        rows.append((int(r['send_us'])-start,int(r['route']),r['kind'],int(r['bytes']),r['result']))
    return rows
def diff(a,b):
    result={}
    for name,select in [('all',lambda r:True),('media',lambda r:r[2]=='media'),('control',lambda r:r[2]=='control')]:
        for i,(l,r) in enumerate(zip_longest(filter(select,a),filter(select,b))):
            if l is None or r is None or l[:4]!=r[:4]:break
        else: i,l,r=-1,None,None
        result[name+'_equal_prefix']=i if i>=0 else 'ALL'
        for k,z in [('ref',l),('new',r)]:
            for field,value in zip(('us','route','kind','bytes'),z[:4] if z else ['NA']*4):
                result[name+'_'+k+'_'+field]=value
    return result
def run(arms,tag,base=q.ROOT,detail=False):
    if not detail:f.run(arms,tag,base)
    q.VERSIONS.update(arms)
    roster,seal=q.roster_and_seal()
    repairs,breaks=[],[]
    for sample in roster:
        key=sample["key"]
        ref=track(q.validated('F1',key,seal,base))
        for version in arms:
            folder=q.validated(version,key,seal,base)
            ident={k:sample[k] for k in ('key','family','mode','route')}
            ident['version']=version
            repairs.append(dict(**ident,**repair(folder)))
            if version!='F1':breaks.append(dict(**ident,**diff(ref,track(folder))))
    t.write_table(tag+'-repairs.tsv',repairs)
    t.write_table(tag+'-drift.tsv',breaks)
if __name__=='__main__':
    run(ARMS,'warm',detail='--detail' in sys.argv)
    if '--first' not in sys.argv:
        run({a:b for a,b in ARMS.items() if a!='H'},'warm-repeat',q.ROOT/'warm-repeat-pair')

def identical_build():
    import json
    roster,seal=q.roster_and_seal()
    q.VERSIONS.update(ARMS)
    a,b=q.ROOT,q.ROOT/'warm-repeat-pair'
    def identity(base):
        return json.loads((base/ARMS['F1'][0]/'manifest.json').read_text())['binary']
    q.check(identity(a)==identity(b),'not the same runner')
    rows=[]
    for sample in roster:
        key=sample['key']
        ref=q.validated('F1',key,seal,a)
        other=q.validated('F1',key,seal,b)
        row={k:sample[k] for k in ('key','family','mode','route')}
        rows.append(dict(**row,binary=identity(a),**diff(track(ref),track(other))))
    t.write_table('warm-same-runner.tsv',rows)
if __name__=='__main__' and '--first' not in sys.argv:
    identical_build()
