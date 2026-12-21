"""Reconstruct successes and failed targeting from sealed packet and pixel logs."""
from pathlib import Path
import sys,json
sys.path.insert(0,str(Path(__file__).resolve().parent))
import dependency_drop as d
root=Path(sys.argv[1])
for name,layer in [('ddloss3',1),('ddloss4',1),('tloss1',2)]:
    p=root/name
    data=(p/'seed.world').read_text()
    _,_,_,frames,g=d.timeline(d.attempt(p,'clean',None,data),layer)
    i=d.choose(frames,g,layer)
    for part,j in [('middle',i+1),('base',i)]:
        if not (p/part).exists():continue
        plan=d.select(frames[j],g)
        folder=d.attempt(p,part,None,data,plan)
        if name=='ddloss4' and part=='base':
            d.check(not any(r['result']=='drop' for r in d.read(folder/'datagrams.tsv')),'unexpected dropout')
            print(name,part,'target miss, excluded')
            continue
        print(name,part,json.dumps(d.prove(folder,layer,plan,j,frames[j][0]['dd_tid']),sort_keys=True))
