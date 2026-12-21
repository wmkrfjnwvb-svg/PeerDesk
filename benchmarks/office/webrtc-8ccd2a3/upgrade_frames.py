"""Reconstruct actual size increases and two observable indicators of recent motion."""
from pathlib import Path
import re,sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from keycost_study import ARMS,f
q,t=f.q,f.t


def nums(value):
    return tuple(map(int,re.findall(r'\d+',value)))


def growth(folder):
    sources={r['source']:int(r['generated_us']) for r in q.read(folder/'sources.csv',',') if r['source']}
    prev=key=None
    for x in q.read(folder/'accepted.tsv'):
        size=nums(x['size'])
        q.check(len(size)==2 and min(size)>0 and x['source'] in sources,'unmatched accepted output')
        area=size[0]*size[1]
        if prev and area>prev[1]:
            prior,old=prev
            pre=nums(prior['rate_bps'])[0]
            actual=nums(x['rate_bps'])[0]
            at=int(x['observed_us'])
            price=round(8e6*key[0]*area/old/pre) if key and key[1]==old and pre else 'NA'
            age=at-sources[x['source']]
            source_gap=sources[x['source']]-sources[prior['source']]
            q.check(age>=0 and source_gap>=0,'time reversal')
            yield dict(frame=x["frame"],source=x['source'],at_us=at,source_gap_us=source_gap,
                       source_age_us=age,adjacent_changes=int(0<source_gap<200000),
                       recent_change=int(age<200000),old_pixels=old,new_pixels=area,
                       previous_bps=pre,predicted_us=price,actual_bps=actual,au_bytes=x['au_bytes'],
                       equivalent_us=round(8e6*int(x['au_bytes'])/actual) if actual else 'NA')
        prev=x,area
        if x['class']=='Key':
            key=int(x['au_bytes']),area


def run(arms,stem):
    _,seal=q.roster_and_seal()
    data=[]
    for count,postfix in [(24,''),(32,'-extra')]:
        q.VERSIONS={v:(path.replace('-24','-'+str(count)),rev) for v,(path,rev) in arms.items()}
        for row in q.read(q.ROOT/(stem+postfix+'-trials.tsv')):
            folder=q.validated(row['version'],row['key'],seal,q.ROOT)
            info={k:row[k] for k in ('key','version','family','mode','route')}
            data.extend(dict(**info,count=count,**item) for item in growth(folder))
    t.write_table(stem+'-upgrades.tsv',data)
    for count in (24,32):
        for version in arms:
            rows=[r for r in data if r['count']==count and r['version']==version]
            print(count,version,len(rows),sum(r['adjacent_changes'] for r in rows),
                  sum(r['recent_change'] for r in rows),flush=True)


if __name__=='__main__':
    run(ARMS,'keycost')
