"""Evaluate all marker inputs from the next 96 unique product jobs."""
import json
import sys
from pathlib import Path
from collections import Counter

sys.path.insert(0,str(Path(__file__).resolve().parent))
from order_study import ARMS, s
from shared_path import q,t


def run(variants,prefix='more',reference='path-32'):
    _,parent=q.roster_and_seal()
    roster=list(q.read(q.ROOT/reference/'paired.tsv'))
    index=list(q.read(q.ROOT/'baseline-index.tsv'))[24:120]
    selected=[r for r in index if r['mode']=='marker']
    q.check(len(index)==96 and len(roster)==len(selected)==32,"extended count")
    for x,y in zip(roster,selected):
        q.check(all(x[k]==y[k] for k in ('key','family','name','mode','route')) and
                'baseline-'+x['volume']==y['archive'],"selection changed")
    checks=['network.tsv','datagrams.tsv','wire.tsv']
    for version,(original,rev) in variants.items():
        name=original.replace('-24','-32')
        manifest=json.loads((q.ROOT/name/"manifest.json").read_text())
        expected=json.loads((q.ROOT/original/"manifest.json").read_text())
        q.check(manifest['binary']==expected['binary'] and manifest['revision']==rev,
                "extended run changed executable")
        q.check(manifest['paired_sha256']==q.sha(q.ROOT/name/'paired.tsv')==
                q.sha(q.ROOT/reference/'paired.tsv'),"extended task set")
        t.ARMS[version]=(name,rev)
    t.run(q.ROOT,prefix+"-trials.tsv",list(variants),roster,parent)
    summary=[]
    for family in ['Microsoft','4G','5G','other']:
        for arm in variants:
            rows=[r for r in q.read(q.ROOT/(prefix+"-trials.tsv"))
                  if r['family']==family and r['version']==arm]
            q.check(len(rows)==8,"extended group")
            for r in rows:
                folder=q.validated(arm,r["key"],parent,q.ROOT)
                q.check(all((folder/f).is_file() for f in checks),'missing observer')
                list(s.observations(folder,r['route']))
                s.feedback(folder,False)
            raw={k:sum(int(r[k]) for r in rows) for k in ['issued','timely','visible','nacks_tx']}
            summary.append(dict(family=family,version=arm,passed=sum(r['verdict']=='pass' for r in rows),
                **raw,min_fps=min(float(r['steady_fps']) for r in rows),
                max_gap_p99_us=max(int(r['gap_p99_us']) for r in rows)))
    t.write_table(prefix+'-groups.tsv',summary)


if __name__=='__main__':
    run(ARMS)
