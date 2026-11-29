import sys,statistics as st
def load(p):
    F=[];meta=''
    seen=set()
    for l in open(p,encoding='utf-8'):
        if l.startswith('#META'): meta=l
        if l.startswith('F,'):
            a=l.rstrip('\n').split(',')
            # size field has a comma: Some((w, h))
            if 'Some((' in l:
                at,fid,cls,o,b,bud=a[1:7]; rest=a[9:]
            else:
                at,fid,cls,o,b,bud=a[1:7]; rest=a[8:]
            k=(at,fid,o)
            if k in seen: continue
            seen.add(k)
            F.append(dict(at=int(at),id=int(fid),cls=cls,o=o,b=int(b),bud=int(bud),took=int(rest[0]),enc=int(rest[1]),conv=int(rest[2]),hw=rest[4],size=l.split('Some((')[1].split('))')[0] if 'Some((' in l else ''))
    return meta,F
for p in sys.argv[1:]:
    meta,F=load(p)
    sent=[f for f in F if f['o']=='sent']
    print('==',p.split('/')[-1], 'sent',len(sent),'dropped',sum(f['o']=='dropped' for f in F))
    for cls in ('Key','Content','Refine'):
        s=[f for f in sent if f['cls']==cls]
        if not s: continue
        r=sorted(f['b']/max(f['bud'],1) for f in s)
        b=sorted(f['b'] for f in s)
        q=lambda v,p:v[p*(len(v)-1)//100]
        print(f"  {cls:8} n={len(s):4} bytes p10/p50/p90/max {q(b,10)}/{q(b,50)}/{q(b,90)}/{b[-1]}  bytes/budget p10/p50/p90 {q(r,10):.2f}/{q(r,50):.2f}/{q(r,90):.2f}  sum {sum(b)//1000} KB vs budget {sum(f['bud'] for f in s)//1000} KB")
    # refine runs
    runs=[];cur=[]
    for f in sent:
        if f['cls']=='Refine': cur.append(f)
        else:
            if cur: runs.append(cur)
            cur=[]
    if cur: runs.append(cur)
    full=[r for r in runs if len(r)>=10]
    print(f"  refine runs {len(runs)}, >=10 frames {len(full)}; lengths max {max((len(r) for r in runs),default=0)}")
    if full:
        n=max(len(r) for r in full)
        for i in range(min(n,14)):
            v=[r[i]['b'] for r in full if len(r)>i]
            bu=[r[i]['bud'] for r in full if len(r)>i]
            print(f"    refine #{i+1:2}: n={len(v):3} median {int(st.median(v)):6} B  p90 {sorted(v)[9*(len(v)-1)//10]:6}  budget median {int(st.median(bu))}")
        last=[r[-1]['b'] for r in full]; tot=[sum(x['b'] for x in r) for r in full]
        print(f"    last refine frame: median {int(st.median(last))} B, >=1000B in {sum(x>=1000 for x in last)}/{len(last)} runs; run total median {int(st.median(tot))//1000} KB")
