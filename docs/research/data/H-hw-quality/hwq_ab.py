import sys,statistics as st
def load(p):
    F=[];B=[];seen=set()
    for l in open(p,encoding='utf-8'):
        a=l.rstrip('\n').split(',')
        if a[0]=='F':
            k=(a[1],a[2],a[4])
            if k in seen: continue
            seen.add(k)
            off=9 if 'Some((' in l else 8
            F.append(dict(t=int(a[1])/1e6,cls=a[3],o=a[4],b=int(a[5]),bud=int(a[6]),took=int(a[off])/1e3,enc=int(a[off+1])/1e3,reason=a[-1]))
        elif a[0]=='B':
            B.append((int(a[1])/1e6,int(a[2]),a[4]))
    return F,B
def q(v,p):
    v=sorted(v); return v[p*(len(v)-1)//100] if v else 0
for p in sys.argv[1:]:
    F,B=load(p); sent=[f for f in F if f['o']=='sent']
    dur=sent[-1]['t']-sent[0]['t']
    print('==',p.split('/')[-1],f"时长 {dur:.0f}s 出帧 {len(sent)} 平均 {len(sent)/dur:.1f} fps, 总 {sum(f['b'] for f in sent)/1e6:.1f} MB = {sum(f['b'] for f in sent)*8/dur/1e6:.2f} Mbps; 码率目标 p10/p50/p90 {q([b[1] for b in B],10)/1e6:.1f}/{q([b[1] for b in B],50)/1e6:.1f}/{q([b[1] for b in B],90)/1e6:.1f} Mbps")
    print(f"  编码任务耗时 took p50/p90/p99/max ms: {q([f['took'] for f in sent],50):.0f}/{q([f['took'] for f in sent],90):.0f}/{q([f['took'] for f in sent],99):.0f}/{max(f['took'] for f in sent):.0f}; 编码器本身 p50/p90 {q([f['enc'] for f in sent],50):.0f}/{q([f['enc'] for f in sent],90):.0f}")
    # fps per second distribution in active seconds
    per={}
    for f in sent: per.setdefault(int(f['t']),[]).append(f)
    act=[len(v) for v in per.values() if sum(x['cls']!='Refine' for x in v)>=5]
    print(f"  有动静的秒（≥5 个变化帧）{len(act)} 秒：帧率 p10/p50/p90 {q(act,10)}/{q(act,50)}/{q(act,90)}")
    over=[f for f in sent if f['cls']!='Refine' and f['b']>2*f['bud']]
    print(f"  超过预算 2 倍的变化帧/关键帧 {len(over)} 个；>100KB {sum(f['b']>100000 for f in sent)} 个")
    # refine runs: ended by convergence (gap>0.3s to next sent) or interrupted
    runs=[];cur=[]
    for i,f in enumerate(sent):
        if f['cls']=='Refine': cur.append(i)
        elif cur: runs.append(cur);cur=[]
    if cur: runs.append(cur)
    done=0;cut=0;tot_done=[];tot_cut=[];len_done=[]
    for r in runs:
        last=sent[r[-1]]; nxt=sent[r[-1]+1] if r[-1]+1<len(sent) else None
        total=sum(sent[i]['b'] for i in r)
        if nxt is None or nxt['t']-last['t']>0.3: done+=1; tot_done.append(total); len_done.append(len(r))
        else: cut+=1; tot_cut.append(total)
    print(f"  补清晰 {len(runs)} 次：自己停下的 {done} 次（帧数中位 {int(st.median(len_done)) if len_done else 0}，总量中位 {int(st.median(tot_done))//1000 if tot_done else 0} KB，最大 {max(tot_done,default=0)//1000} KB），被新的变化打断 {cut} 次（总量中位 {int(st.median(tot_cut))//1000 if tot_cut else 0} KB）")
    # big events: key frames or content > 60KB
    ev=[f for f in sent if (f['cls']=='Key' or f['b']>60000) and f['t']>2]
    print("  大变化（关键帧或 >60KB）:")
    last_t=-9
    for e in ev:
        if e['t']-last_t<1.5: continue
        last_t=e['t']
        w=[f for f in sent if e['t']-1<=f['t']<e['t']+3]
        pre=[f for f in sent if e['t']-1<=f['t']<e['t']]
        post=[f for f in sent if e['t']<f['t']<=e['t']+2]
        rate_pre=[b[1] for b in B if e['t']-1<=b[0]<e['t']]; rate_post=[b[1] for b in B if e['t']<b[0]<=e['t']+2]
        gap=min((f['t']-e['t'] for f in sent if f['t']>e['t']),default=0)
        print(f"   t={e['t']:6.1f}s {e['cls']:7} {e['b']//1000:4} KB 预算 {e['bud']/1000:5.1f} KB ({e['b']/max(e['bud'],1):4.1f}×) 编码 {e['took']:4.0f} ms | 之前1s 码率 {q(rate_pre,50)/1e6:4.1f} Mbps | 之后2s: 码率最低 {min(rate_post,default=0)/1e6:4.1f} Mbps, 出帧 {len(post)}（变化 {sum(f['cls']=='Content' for f in post)}/补清晰 {sum(f['cls']=='Refine' for f in post)}/关键 {sum(f['cls']=='Key' for f in post)}），共 {sum(f['b'] for f in post)//1000} KB，下一帧隔 {gap*1000:.0f} ms | {e['reason'][:14]}")
