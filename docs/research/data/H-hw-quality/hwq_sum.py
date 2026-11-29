import re,sys
f=sys.argv[1]; lo=sys.argv[2]; hi=sys.argv[3]
cur={}
for l in open(f,encoding='utf-8',errors='replace'):
    t=l[11:19]
    if not (lo<=t<=hi): continue
    m=re.search(r'发送 帧 (\d+) 关键帧 (\d+) 画面 (\d+) kbps 线上 (\d+) kbps 目标 (\d+) kbps 帧率上限 (\d+)',l)
    if m:
        if cur: print(cur)
        cur={'t':t,'frames':int(m[1]),'key':int(m[2]),'pic_kbps':int(m[3]),'target':int(m[5]),'fpscap':int(m[6])}
    m=re.search(r'出帧 (\d+) 个，帧大小 (\d+)/(\d+) KB',l)
    if m: cur['avg/max KB']=(int(m[2]),int(m[3]))
    m=re.search(r'每帧预算 (\d+) KB',l)
    if m: cur['budget KB']=int(m[1])
    m=re.search(r'采集 新画面 (\d+) 帧',l)
    if m: cur['new']=int(m[1])
if cur: print(cur)
