"""Compare RFC 8888 with native FEC enabled or selected by recent reports."""
from pathlib import Path
import sys
import collections

sys.path.insert(0, str(Path(__file__).resolve().parent))
import feedback_study as f
from feedback_study import q,t
import scroll_delivery

ARMS={
    "W": f.c.W,
    "Z0": ("combo-24","845498308c1b5d1d849fec4bddc624b08d0270b8"),
    "Z1": ("window-24","cd818aed92e07d79a53270d31207da25608fe025")
}


def record(folder,version):
    events=list(q.read(folder/"rtc.tsv"))
    epoch=next(int(e["world_us"]) for e in events if e["event"]=="trace_start")
    bins=collections.defaultdict(collections.Counter)
    fmt={"96":"media","97":"rtx_stream","35":"fec"}
    for x in q.read(folder/"wire.tsv"):
        v=q.parse(x["value"])
        if v["sim_wire"]!="tx":
            continue
        second=(int(x["world_us"])-epoch)//1000000
        q.check(v["pt"] in fmt,"unknown payload")
        q.check(version!="W" or v["pt"]!="35","FEC on unprotected control")
        bins[second][fmt[v["pt"]]]+=int(v["payload"])
        bins[second]["padding"]+=int(v["pad"])
        bins[second]["fec_packets"]+=int(v["pt"]=="35")
    flags={r["event"] for r in q.read(folder/"playout.tsv") if r["value"]=="true"}
    q.check(({"flexfec_Offer","flexfec_Answer","fec_fr_Offer"}<=flags)==(version!="W"),"FEC negotiation mismatch")
    totals=collections.Counter()
    for b in bins.values():
        totals.update(b)
    obs={}
    for x in events:
        if x["host"]=="true" and x["event"]=="stats":
            at=int(x["world_us"])-epoch
            stats=q.parse(x["value"])
            if version=="Z1":
                row={k:int(stats[k]) for k in ("repair_samples","repair_reports","repair_missing",
                      "repair_allocation","repair_on","repair_off")}
                q.check(0<=row["repair_missing"]<=row["repair_reports"]<=128,"invalid report counts")
                obs[at]=row
    if version=="Z1":
        q.check(obs and max(r["repair_samples"] for r in obs.values())>0,"no protection updates")
    fields=["media","rtx_stream","fec","padding","fec_packets"]
    return ({k:totals[k] for k in fields},
            [dict(second=n,**{k:b[k] for k in fields}) for n,b in sorted(bins.items())],
            [dict(at_us=n,**o) for n,o in sorted(obs.items())])


def run(arms,tag):
    roster,seal=q.roster_and_seal()
    t.ARMS.update(ARMS)
    t.run(q.ROOT,tag+"-trials.tsv",arms,roster,seal)
    totals=[]
    detail=[]
    counters=[]
    for sample in roster:
        for version in arms:
            folder=q.validated(version,sample["key"],seal,q.ROOT)
            identity={k:sample[k] for k in ("key","family","mode","route")}
            identity["version"]=version
            data,bins,obs=record(folder,version)
            start=f.c.startup(folder,version)
            totals.append(dict(**identity,**start,**data))
            detail.extend(dict(**identity,**b) for b in bins)
            counters.extend(dict(**identity,**s) for s in obs)
    t.write_table(tag+"-feedback.tsv",totals)
    t.write_table(tag+"-traffic.tsv",detail)
    if counters:
        t.write_table(tag+"-stats.tsv",counters)
    scroll_delivery.run({k:ARMS[k] for k in arms},tag)


if __name__=="__main__":
    run(list(ARMS),"protection")
