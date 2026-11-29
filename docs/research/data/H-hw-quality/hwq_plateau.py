import sys,collections
for p in sys.argv[1:]:
    seen=set();rows=[]
    for l in open(p,encoding='utf-8'):
        if not l.startswith('F,'): continue
        a=l.split(',')
        if a[4]!='sent': continue
        k=(a[1],a[2])
        if k in seen: continue
        seen.add(k); rows.append((int(a[1]),int(a[2]),a[3],int(a[5]),int(a[6]),'1120' in a[7]))
    # find runs of >=4 consecutive sent frames whose sizes are within 1% of each other
    out=[];i=0
    while i<len(rows):
        j=i
        while j+1<len(rows) and abs(rows[j+1][3]-rows[i][3])<=max(40,rows[i][3]//100): j+=1
        if j-i>=3: out.append((rows[i][0]/1e6,j-i+1,rows[i][3],rows[i][4]))
        i=j+1
    c=collections.Counter(round(o[2],-2) for o in out)
    print(p.split('/')[-1][:26],'plateaus',len(out),'frames in plateaus',sum(o[1] for o in out),'/',len(rows),'sizes',c.most_common(6))
    for o in out[:6]: print(f"   t={o[0]:.1f}s n={o[1]} size={o[2]} budget={o[3]}  implied {o[2]*8*60/1e6:.2f} Mbps@60 asked {o[3]*8*60/1e6:.1f} Mbps")
