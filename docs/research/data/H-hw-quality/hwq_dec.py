import sys,glob,statistics as st
def q(v,p): v=sorted(v); return v[p*(len(v)-1)//100]
def corr(x,y):
    n=len(x); mx=sum(x)/n; my=sum(y)/n
    sx=sum((a-mx)**2 for a in x)**.5; sy=sum((b-my)**2 for b in y)**.5
    return sum((a-mx)*(b-my) for a,b in zip(x,y))/(sx*sy) if sx and sy else 0
for c in sorted(glob.glob('hwq-out/*controller.txt')):
    sid=c.split('-')[-2]
    h=glob.glob(f'hwq-out/*{sid}-host.txt')
    V={}
    for l in open(c):
        if l.startswith('V,'):
            a=l.strip().split(','); V[int(a[2])]=(int(a[1]),a[3],int(a[4]),int(a[5]))
    F={}
    if h:
        for l in open(h[0],encoding='utf-8'):
            if l.startswith('F,'):
                a=l.split(',')
                if a[4]=='sent': F[int(a[2])]=(a[3],int(a[5]),'1120' in a[7] or '970' in a[7])
    d=[v[2]/1000 for v in V.values()]
    res={}
    for v in V.values(): res[v[1]]=res.get(v[1],0)+1
    print(f"== {sid} frames {len(V)} results {res} decode ms p10/p50/p90/p99/max {q(d,10):.1f}/{q(d,50):.1f}/{q(d,90):.1f}/{q(d,99):.1f}/{max(d):.1f}  present p50/p90 {q([v[3]/1000 for v in V.values()],50):.1f}/{q([v[3]/1000 for v in V.values()],90):.1f}")
    both=[(F[i],V[i]) for i in V if i in F]
    if not both: continue
    x=[f[1] for f,v in both]; y=[v[2]/1000 for f,v in both]
    print(f"   paired {len(both)}  corr(bytes,decode)={corr(x,y):.2f}")
    for cls in ('Key','Content','Refine'):
        s=[v[2]/1000 for f,v in both if f[0]==cls]
        if s: print(f"   {cls:8} n={len(s):4} decode p50/p90/max {q(s,50):.1f}/{q(s,90):.1f}/{max(s):.1f}")
    for lo,hi in ((0,2000),(2000,5000),(5000,15000),(15000,40000),(40000,10**9)):
        s=[v[2]/1000 for f,v in both if lo<=f[1]<hi and f[0]!='Key']
        if s: print(f"   bytes {lo:6}-{hi:<10} n={len(s):4} decode p50/p90 {q(s,50):.1f}/{q(s,90):.1f}")
    # time trend: first vs last third
    ids=sorted(V); n=len(ids)//3
    a=[V[i][2]/1000 for i in ids[:n]]; b=[V[i][2]/1000 for i in ids[-n:]]
    print(f"   first third p50 {q(a,50):.1f}  last third p50 {q(b,50):.1f}")
    # after gap: decode time vs time since previous frame
    gaps=[];prev=None
    for i in ids:
        if prev is not None: gaps.append((V[i][0]-V[prev][0],V[i][2]/1000))
        prev=i
    for lo,hi in ((0,25000),(25000,60000),(60000,500000),(500000,10**12)):
        s=[d for g,d in gaps if lo<=g<hi]
        if s: print(f"   gap {lo//1000:5}-{hi//1000:<9} ms n={len(s):4} decode p50/p90 {q(s,50):.1f}/{q(s,90):.1f}")
